//! 7TV emotes. Ported from `providers/seventv/SeventvEmotes.cpp` and
//! `SeventvAPI.cpp`, including the emote changes the event API reports
//! (`SeventvEmotes::addEmote`, `updateEmote`, `getEmoteSet`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;

use crate::{Emote, EmoteMap, FetchError, Image, ImageSet, Provider, get_text};

pub const GLOBAL_EMOTE_SET_URL: &str = "https://7tv.io/v3/emote-sets/global";
pub const USER_URL: &str = "https://7tv.io/v3/users/twitch/";
pub const KICK_USER_URL: &str = "https://7tv.io/v3/users/kick/";
pub const EMOTE_SET_URL: &str = "https://7tv.io/v3/emote-sets/";
/// `API_URL_PRESENCES`, with the 7TV user ID in place of `{}`.
pub const PRESENCES_URL: &str = "https://7tv.io/v3/users/{}/presences";

static ALLOW_AVIF: AtomicBool = AtomicBool::new(false);

/// `allowAvifImages`: prefer AVIF over WEBP for emotes parsed from now on.
/// Emotes already loaded keep their images, as in C++.
pub fn set_allow_avif(allow: bool) {
    ALLOW_AVIF.store(allow, Ordering::Relaxed);
}

static SHOW_UNLISTED: AtomicBool = AtomicBool::new(false);

/// `showUnlistedSevenTVEmotes`: keep unlisted emotes in sets parsed from
/// now on (`checkEmoteVisibility`). Loaded sets need a reload to change.
pub fn set_show_unlisted(show: bool) {
    SHOW_UNLISTED.store(show, Ordering::Relaxed);
}

/// `SeventvEmoteSetFlag::Personal`.
const EMOTE_SET_FLAG_PERSONAL: i64 = 1 << 2;

/// `SeventvActiveEmoteFlag::ZeroWidth`.
const ACTIVE_FLAG_ZERO_WIDTH: i64 = 1 << 0;
/// `SeventvEmoteFlag::ContentTwitchDisallowed`.
const EMOTE_FLAG_TWITCH_DISALLOWED: i64 = 1 << 24;

#[derive(Deserialize)]
struct ActiveEmote {
    id: String,
    name: String,
    #[serde(default)]
    flags: i64,
    #[serde(default)]
    data: Option<EmoteData>,
}

#[derive(Deserialize)]
struct EmoteData {
    #[serde(default)]
    name: String,
    #[serde(default)]
    flags: i64,
    #[serde(default)]
    listed: bool,
    #[serde(default)]
    owner: Option<Owner>,
    host: Host,
    /// E.g. `["LISTED", "PERSONAL"]`.
    #[serde(default)]
    state: Vec<String>,
}

#[derive(Deserialize)]
struct Owner {
    #[serde(default)]
    display_name: String,
}

#[derive(Deserialize)]
struct Host {
    /// `//cdn.7tv.app/emote/{id}`
    url: String,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    name: String,
    /// The first frame of an animated image.
    #[serde(default)]
    static_name: Option<String>,
    #[serde(default)]
    width: f32,
    #[serde(default)]
    height: Option<f32>,
    format: String,
}

#[derive(Deserialize)]
struct EmoteSet {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    flags: i64,
    #[serde(default)]
    emotes: Vec<ActiveEmote>,
}

#[derive(Deserialize)]
struct User {
    #[serde(default)]
    emote_set: Option<EmoteSet>,
    #[serde(default)]
    user: Option<UserInfo>,
}

#[derive(Deserialize)]
struct UserInfo {
    #[serde(default)]
    id: String,
    #[serde(default)]
    connections: Vec<Connection>,
    #[serde(default)]
    emote_sets: Vec<EmoteSetRef>,
    #[serde(default)]
    avatar_url: String,
}

/// An entry of `user.emote_sets`: only the ID and flags are read.
#[derive(Deserialize)]
struct EmoteSetRef {
    #[serde(default)]
    id: String,
    #[serde(default)]
    flags: i64,
}

/// Our own 7TV account (`TwitchAccount::loadSeventvUserID`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnUser {
    /// The 7TV user ID, for presence updates.
    pub user_id: String,
    /// The first emote set flagged `Personal`, if any.
    pub personal_emote_set_id: Option<String>,
}

#[derive(Deserialize)]
struct Connection {
    #[serde(default)]
    platform: String,
}

/// `SeventvEmotes::ChannelInfo`: what to subscribe to for live updates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelInfo {
    /// The 7TV user ID.
    pub user_id: String,
    /// The active emote set's ID.
    pub emote_set_id: String,
    /// Which of the user's connections is the Twitch one.
    pub twitch_connection_index: usize,
}

/// The format `createImageSet` picks: AVIF when allowed and the emote has
/// it, WEBP otherwise.
fn target_format(files: &[File], allow_avif: bool) -> &'static str {
    if allow_avif && files.iter().any(|f| f.format == "AVIF") {
        "AVIF"
    } else {
        "WEBP"
    }
}

/// `SeventvEmotes::createImageSet`: the first four files of the target
/// format, each scaled against the first; the third slot prefers 4x and
/// falls back to 3x.
fn image_set(host: &Host) -> Option<ImageSet> {
    let format = target_format(&host.files, ALLOW_AVIF.load(Ordering::Relaxed));
    image_set_in(host, false, format)
}

/// [`image_set`], with `use_static` picking each file's still image where
/// there is one (`createImageSet(json, useStatic)`).
fn image_set_with(host: &Host, use_static: bool) -> Option<ImageSet> {
    image_set_in(host, use_static, "WEBP")
}

fn image_set_in(host: &Host, use_static: bool, format: &str) -> Option<ImageSet> {
    let mut images: Vec<(Image, [f32; 2])> = Vec::new();
    let mut base_width = 0.0;
    for file in host.files.iter().filter(|f| f.format == format).take(4) {
        let scale = if base_width > 0.0 {
            base_width / file.width
        } else {
            base_width = file.width;
            1.0
        };
        let name = match &file.static_name {
            Some(still) if use_static && !still.is_empty() => still,
            _ => &file.name,
        };
        images.push((
            Image {
                url: format!("https:{}/{name}", host.url),
                scale,
            },
            [file.width, file.height.unwrap_or(16.0)],
        ));
    }
    let size = images.first()?.1;
    let mut it = images.into_iter().map(|(img, _)| img);
    let (x1, x2, x3, x4) = (it.next(), it.next(), it.next(), it.next());
    Some(ImageSet {
        images: [x1, x2, x4.or(x3)],
        size,
        fit: false,
    })
}

/// A 7TV cosmetic's images from its `host` JSON, animated and still
/// (`SeventvBadges::createBadge` with `animateSevenTVBadges` on and off).
/// `None` when it has no WEBP images.
pub fn cosmetic_image_sets(host: &serde_json::Value) -> Option<(ImageSet, ImageSet)> {
    let host = Host::deserialize(host).ok()?;
    Some((image_set_with(&host, false)?, image_set_with(&host, true)?))
}

/// `SeventvEmoteSetKind`: where an emote comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetKind {
    Global,
    Channel,
    /// A user's personal emote set, usable only by them.
    Personal,
}

impl SetKind {
    /// `kindToString`.
    fn name(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Channel => "Channel",
            Self::Personal => "Personal",
        }
    }

    /// The kind an emote's tooltip names.
    fn of_tooltip(tooltip: &str) -> Self {
        [Self::Global, Self::Personal]
            .into_iter()
            .find(|k| tooltip.contains(&format!("\n{} 7TV Emote", k.name())))
            .unwrap_or(Self::Channel)
    }
}

/// `createTooltip` / `createAliasedTooltip`.
fn tooltip(name: &str, base_name: Option<&str>, author: &str, kind: SetKind) -> String {
    let kind = kind.name();
    match base_name {
        Some(base) => format!("{name}\nAlias of {base}\n{kind} 7TV Emote\nBy: {author}"),
        None => format!("{name}\n{kind} 7TV Emote\nBy: {author}"),
    }
}

/// `createEmote`, after `checkEmoteVisibility`; `None` if the emote is
/// hidden or has no images.
fn make_emote(active: ActiveEmote, kind: SetKind) -> Option<Emote> {
    let data = active.data?;
    // checkEmoteVisibility.
    if (!data.listed && !SHOW_UNLISTED.load(Ordering::Relaxed))
        || data.flags & EMOTE_FLAG_TWITCH_DISALLOWED != 0
    {
        return None;
    }
    // Personal sets may only use emotes 7TV allows there.
    if kind == SetKind::Personal && !data.state.iter().any(|s| s == "PERSONAL") {
        return None;
    }
    let Some(images) = image_set(&data.host) else {
        tracing::debug!(emote = active.name, "7TV emote without images");
        return None;
    };
    let author = data
        .owner
        .map(|o| o.display_name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "<deleted>".to_owned());
    let base_name = (active.name != data.name).then_some(data.name.as_str());
    Some(Emote {
        images,
        tooltip: tooltip(&active.name, base_name, &author, kind),
        home_page: Some(format!("https://7tv.app/emotes/{}", active.id)),
        zero_width: active.flags & ACTIVE_FLAG_ZERO_WIDTH != 0,
        provider: Provider::SevenTv,
        id: active.id,
        name: active.name,
    })
}

fn parse_emotes(emotes: Vec<ActiveEmote>, kind: SetKind) -> EmoteMap {
    let mut map = EmoteMap::new();
    for active in emotes {
        if let Some(emote) = make_emote(active, kind) {
            map.insert(emote.name.clone(), Arc::new(emote));
        }
    }
    map
}

/// `SeventvEmotes::addEmote`: the channel emote an event API `pushed`
/// value describes, or `None` if it is hidden or has no images.
pub fn parse_active_emote(json: &serde_json::Value) -> Option<Emote> {
    parse_set_emote(json, SetKind::Channel)
}

/// [`parse_active_emote`] for a set of the given kind (personal sets).
pub fn parse_set_emote(json: &serde_json::Value, kind: SetKind) -> Option<Emote> {
    let active = ActiveEmote::deserialize(json).ok()?;
    make_emote(active, kind)
}

/// `createUpdatedEmote`: `old` renamed to `new_name`, keeping its images.
/// Renaming an alias back to the emote's own name drops the alias.
pub fn renamed(old: &Emote, new_name: &str) -> Emote {
    // The author and original name are only kept in the tooltip:
    // "name\n[Alias of base\n]Channel 7TV Emote\nBy: author".
    let lines: Vec<&str> = old.tooltip.lines().collect();
    let author = lines
        .last()
        .and_then(|l| l.strip_prefix("By: "))
        .unwrap_or("<deleted>");
    let base_name = lines
        .iter()
        .find_map(|l| l.strip_prefix("Alias of "))
        .unwrap_or(&old.name);
    let kind = SetKind::of_tooltip(&old.tooltip);
    let to_non_aliased = base_name == new_name;
    Emote {
        name: new_name.to_owned(),
        tooltip: tooltip(
            new_name,
            (!to_non_aliased).then_some(base_name),
            author,
            kind,
        ),
        ..old.clone()
    }
}

/// Parses `GET /v3/emote-sets/global`.
pub fn parse_global(json: &str) -> Result<EmoteMap, serde_json::Error> {
    let set: EmoteSet = serde_json::from_str(json)?;
    Ok(parse_emotes(set.emotes, SetKind::Global))
}

/// The live-update subscription info from `GET /v3/users/twitch/{id}`
/// (`loadChannelEmotes`'s `ChannelInfo`). `None` without emotes, as the
/// C++ only subscribes when the channel has some.
pub fn parse_channel_info(json: &str) -> Result<Option<ChannelInfo>, serde_json::Error> {
    let user: User = serde_json::from_str(json)?;
    let Some(set) = user.emote_set else {
        return Ok(None);
    };
    if parse_emotes(set.emotes, SetKind::Channel).is_empty() {
        return Ok(None);
    }
    let info = user.user.unwrap_or(UserInfo {
        id: String::new(),
        connections: Vec::new(),
        emote_sets: Vec::new(),
        avatar_url: String::new(),
    });
    let index = info
        .connections
        .iter()
        .position(|c| c.platform == "TWITCH")
        .unwrap_or(info.connections.len());
    Ok(Some(ChannelInfo {
        user_id: info.id,
        emote_set_id: set.id,
        twitch_connection_index: index,
    }))
}

/// Parses `GET /v3/emote-sets/{id}`: the emotes and the set's name
/// (`SeventvEmotes::getEmoteSet`). A set flagged personal holds personal
/// emotes.
pub fn parse_emote_set(json: &str) -> Result<(EmoteMap, String), serde_json::Error> {
    let set: EmoteSet = serde_json::from_str(json)?;
    let kind = if set.flags & EMOTE_SET_FLAG_PERSONAL != 0 {
        SetKind::Personal
    } else {
        SetKind::Channel
    };
    Ok((parse_emotes(set.emotes, kind), set.name))
}

/// `SeventvAPI::getEmoteSet`.
pub async fn fetch_emote_set(
    client: &reqwest::Client,
    emote_set_id: &str,
) -> Result<(EmoteMap, String), FetchError> {
    let url = format!("{EMOTE_SET_URL}{emote_set_id}");
    Ok(parse_emote_set(&get_text(client, &url, |r| r).await?)?)
}

/// `SeventvAPI::getUserByTwitchID`, for [`parse_channel_info`].
pub async fn fetch_channel_info(
    client: &reqwest::Client,
    channel_id: &str,
) -> Result<Option<ChannelInfo>, FetchError> {
    let url = format!("{USER_URL}{channel_id}");
    Ok(parse_channel_info(&get_text(client, &url, |r| r).await?)?)
}

/// Our 7TV user from `GET /v3/users/twitch/{our id}`: `None` when the
/// response has no `user.id` (`loadSeventvUserID`).
pub fn parse_own_user(json: &str) -> Result<Option<OwnUser>, serde_json::Error> {
    let user: User = serde_json::from_str(json)?;
    let Some(info) = user.user.filter(|u| !u.id.is_empty()) else {
        return Ok(None);
    };
    let personal_emote_set_id = info
        .emote_sets
        .into_iter()
        .find(|set| set.flags & EMOTE_SET_FLAG_PERSONAL != 0)
        .map(|set| set.id);
    Ok(Some(OwnUser {
        user_id: info.id,
        personal_emote_set_id,
    }))
}

/// `SeventvAPI::getUserByTwitchID`, for [`parse_own_user`].
pub async fn fetch_own_user(
    client: &reqwest::Client,
    twitch_user_id: &str,
) -> Result<Option<OwnUser>, FetchError> {
    let url = format!("{USER_URL}{twitch_user_id}");
    Ok(parse_own_user(&get_text(client, &url, |r| r).await?)?)
}

/// What the user card reads from a user's 7TV profile
/// (`UserInfoPopup::loadSevenTVAvatar`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// The 7TV user ID (`seventvUserID_`), empty without a 7TV account.
    pub id: String,
    /// `user.avatar_url` as an `https:` URL, `None` when there is none.
    pub avatar_url: Option<String>,
}

/// Reads a [`Profile`] from `GET /v3/users/twitch/{id}`.
pub fn parse_profile(json: &str) -> Result<Profile, serde_json::Error> {
    let user: User = serde_json::from_str(json)?;
    let (id, url) = user.user.map(|u| (u.id, u.avatar_url)).unwrap_or_default();
    let avatar_url = match url {
        url if url.is_empty() => None,
        url if url.starts_with("https:") => Some(url),
        url => Some(format!("https:{url}")),
    };
    Ok(Profile { id, avatar_url })
}

/// The user card's 7TV avatar: [`parse_profile`]'s `avatar_url`.
pub fn parse_avatar_url(json: &str) -> Result<Option<String>, serde_json::Error> {
    Ok(parse_profile(json)?.avatar_url)
}

/// `GET /v3/users/twitch/{id}`, for [`parse_profile`].
pub async fn fetch_profile(
    client: &reqwest::Client,
    twitch_user_id: &str,
) -> Result<Profile, FetchError> {
    let url = format!("{USER_URL}{twitch_user_id}");
    Ok(parse_profile(&get_text(client, &url, |r| r).await?)?)
}

/// [`fetch_profile`] by a user ID on Kick.
pub async fn fetch_kick_profile(
    client: &reqwest::Client,
    kick_user_id: &str,
) -> Result<Profile, FetchError> {
    let url = format!("{KICK_USER_URL}{kick_user_id}");
    Ok(parse_profile(&get_text(client, &url, |r| r).await?)?)
}

/// A 7TV user's page (`SEVENTV_USER_PAGE`), for the user card's
/// "7TV User" button.
pub fn user_page(seventv_user_id: &str) -> String {
    format!("https://7tv.app/users/{seventv_user_id}")
}

/// The body of `SeventvAPI::updatePresence` for a Twitch channel:
/// `UserPresenceKindChannel` (1) with the channel's platform ID.
pub fn presence_payload(twitch_channel_id: &str) -> serde_json::Value {
    serde_json::json!({
        "kind": 1,
        "data": {
            "id": twitch_channel_id,
            "platform": "TWITCH",
        },
    })
}

/// `SeventvAPI::updateTwitchPresence`: tells 7TV we are active in a
/// channel, so everyone there gets our cosmetics and personal emotes.
pub async fn update_presence(
    client: &reqwest::Client,
    seventv_user_id: &str,
    twitch_channel_id: &str,
) -> Result<(), FetchError> {
    let url = PRESENCES_URL.replace("{}", seventv_user_id);
    client
        .post(crate::resolve_url(&url))
        .json(&presence_payload(twitch_channel_id))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Parses `GET /v3/users/twitch/{channel id}`.
pub fn parse_channel(json: &str) -> Result<EmoteMap, serde_json::Error> {
    let user: User = serde_json::from_str(json)?;
    Ok(user
        .emote_set
        .map(|set| parse_emotes(set.emotes, SetKind::Channel))
        .unwrap_or_default())
}

pub async fn fetch_global(client: &reqwest::Client) -> Result<EmoteMap, FetchError> {
    Ok(parse_global(
        &get_text(client, GLOBAL_EMOTE_SET_URL, |r| r).await?,
    )?)
}

/// A channel's emotes. A channel without a 7TV account is
/// [`FetchError::NotFound`].
pub async fn fetch_channel(
    client: &reqwest::Client,
    channel_id: &str,
) -> Result<EmoteMap, FetchError> {
    let url = format!("{USER_URL}{channel_id}");
    Ok(parse_channel(&get_text(client, &url, |r| r).await?)?)
}

/// [`fetch_channel`] for a Kick channel, by its owner's user ID
/// (`loadKickChannelEmotes`).
pub async fn fetch_kick_channel(
    client: &reqwest::Client,
    user_id: &str,
) -> Result<EmoteMap, FetchError> {
    let url = format!("{KICK_USER_URL}{user_id}");
    Ok(parse_channel(&get_text(client, &url, |r| r).await?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avif_is_picked_only_when_allowed_and_present() {
        let host: Host = serde_json::from_str(&format!(
            r#"{{"url":"//cdn.7tv.app/emote/e1","files":{}}}"#,
            r#"[{"name":"1x.avif","width":32,"height":32,"format":"AVIF"},
                {"name":"2x.avif","width":64,"height":64,"format":"AVIF"},
                {"name":"1x.webp","width":32,"height":32,"format":"WEBP"}]"#
        ))
        .unwrap();
        assert_eq!(target_format(&host.files, true), "AVIF");
        assert_eq!(target_format(&host.files, false), "WEBP");
        assert_eq!(target_format(&[], true), "WEBP");
        let set = image_set_in(&host, false, "AVIF").unwrap();
        assert_eq!(
            set.images[0].as_ref().unwrap().url,
            "https://cdn.7tv.app/emote/e1/1x.avif"
        );
        assert_eq!(
            set.images[1].as_ref().unwrap().url,
            "https://cdn.7tv.app/emote/e1/2x.avif"
        );
    }

    #[test]
    fn avatar_url_gets_a_scheme() {
        let json = r#"{"user":{"id":"u","avatar_url":"//cdn.7tv.app/pp/u/a.webp"}}"#;
        assert_eq!(
            parse_avatar_url(json).unwrap().as_deref(),
            Some("https://cdn.7tv.app/pp/u/a.webp")
        );
        assert_eq!(parse_avatar_url(r#"{"user":{"id":"u"}}"#).unwrap(), None);
        assert_eq!(parse_avatar_url("{}").unwrap(), None);
        assert_eq!(parse_profile(r#"{"user":{"id":"u"}}"#).unwrap().id, "u");
        assert_eq!(parse_profile("{}").unwrap(), Profile::default());
    }

    fn files() -> &'static str {
        r#"[{"name":"1x.avif","width":32,"height":32,"format":"AVIF"},
            {"name":"1x.webp","width":32,"height":32,"format":"WEBP"},
            {"name":"2x.webp","width":64,"height":64,"format":"WEBP"},
            {"name":"3x.webp","width":96,"height":96,"format":"WEBP"},
            {"name":"4x.webp","width":128,"height":128,"format":"WEBP"}]"#
    }

    #[test]
    fn parses_emote_sets() {
        let json = format!(
            r#"{{"id":"global","name":"Global","emotes":[
                {{"id":"e1","name":"RainTime","flags":1,"data":{{"name":"RainTime","flags":256,"listed":true,"owner":{{"display_name":"Anatole"}},"host":{{"url":"//cdn.7tv.app/emote/e1","files":{f}}}}}}},
                {{"id":"e2","name":"alias","flags":0,"data":{{"name":"Original","flags":0,"listed":true,"owner":null,"host":{{"url":"//cdn.7tv.app/emote/e2","files":{f}}}}}}},
                {{"id":"e3","name":"unlisted","flags":0,"data":{{"name":"unlisted","flags":0,"listed":false,"host":{{"url":"//x","files":{f}}}}}}},
                {{"id":"e4","name":"banned","flags":0,"data":{{"name":"banned","flags":16777216,"listed":true,"host":{{"url":"//x","files":{f}}}}}}}]}}"#,
            f = files()
        );
        let map = parse_global(&json).unwrap();
        assert_eq!(map.len(), 2, "{:?}", map.keys());

        let rain = &map["RainTime"];
        assert!(rain.zero_width);
        assert_eq!(rain.tooltip, "RainTime\nGlobal 7TV Emote\nBy: Anatole");
        let urls: Vec<_> = rain
            .images
            .images
            .iter()
            .flatten()
            .map(|i| (i.url.as_str(), i.scale))
            .collect();
        assert_eq!(
            urls,
            [
                ("https://cdn.7tv.app/emote/e1/1x.webp", 1.0),
                ("https://cdn.7tv.app/emote/e1/2x.webp", 0.5),
                ("https://cdn.7tv.app/emote/e1/4x.webp", 0.25),
            ]
        );
        assert_eq!(rain.images.size, [32.0, 32.0]);

        assert_eq!(
            map["alias"].tooltip,
            "alias\nAlias of Original\nGlobal 7TV Emote\nBy: <deleted>"
        );
    }

    #[test]
    fn parses_a_channel() {
        let json = format!(
            r#"{{"id":"1","platform":"TWITCH","emote_set":{{"id":"s","emotes":[{{"id":"e1","name":"wideSpeedLaugh3","flags":0,"data":{{"name":"wideSpeedLaugh3","flags":0,"listed":true,"owner":{{"display_name":"x"}},"host":{{"url":"//cdn.7tv.app/emote/e1","files":{f}}}}}}}]}}}}"#,
            f = files()
        );
        let map = parse_channel(&json).unwrap();
        assert!(map["wideSpeedLaugh3"].tooltip.contains("Channel 7TV Emote"));
        assert!(parse_channel(r#"{"id":"1"}"#).unwrap().is_empty());
    }

    #[test]
    fn live_updates_add_and_rename() {
        let json: serde_json::Value = serde_json::from_str(&format!(
            r#"{{"id":"e9","name":"alias","flags":0,"data":{{"name":"Orig","flags":0,"listed":true,"owner":{{"display_name":"Me"}},"host":{{"url":"//cdn.7tv.app/emote/e9","files":{f}}}}}}}"#,
            f = files()
        ))
        .unwrap();
        let emote = parse_active_emote(&json).unwrap();
        assert_eq!(
            emote.tooltip,
            "alias\nAlias of Orig\nChannel 7TV Emote\nBy: Me"
        );
        let other = renamed(&emote, "other");
        assert_eq!(other.name, "other");
        assert_eq!(
            other.tooltip,
            "other\nAlias of Orig\nChannel 7TV Emote\nBy: Me"
        );
        assert_eq!(other.images, emote.images);
        let back = renamed(&other, "Orig");
        assert_eq!(back.tooltip, "Orig\nChannel 7TV Emote\nBy: Me");
        let again = renamed(&back, "x");
        assert_eq!(again.tooltip, "x\nAlias of Orig\nChannel 7TV Emote\nBy: Me");
    }

    #[test]
    fn personal_sets_keep_only_personal_emotes() {
        let emote = |id: &str, state: &str| {
            format!(
                r#"{{"id":"{id}","name":"{id}","flags":0,"data":{{"name":"{id}","flags":0,"listed":true,"state":{state},"owner":{{"display_name":"Me"}},"host":{{"url":"//x","files":{f}}}}}}}"#,
                f = files()
            )
        };
        let json = format!(
            r#"{{"id":"p","name":"Personal","flags":4,"emotes":[{},{}]}}"#,
            emote("ok", r#"["LISTED","PERSONAL"]"#),
            emote("no", r#"["LISTED"]"#)
        );
        let (map, _) = parse_emote_set(&json).unwrap();
        assert_eq!(map.keys().collect::<Vec<_>>(), ["ok"]);
        assert_eq!(map["ok"].tooltip, "ok\nPersonal 7TV Emote\nBy: Me");
        let renamed = renamed(&map["ok"], "alias");
        assert_eq!(
            renamed.tooltip,
            "alias\nAlias of ok\nPersonal 7TV Emote\nBy: Me"
        );
        let live: serde_json::Value =
            serde_json::from_str(&emote("live", r#"["PERSONAL"]"#)).unwrap();
        assert!(parse_set_emote(&live, SetKind::Personal).is_some());
        let not: serde_json::Value = serde_json::from_str(&emote("x", "[]")).unwrap();
        assert!(parse_set_emote(&not, SetKind::Personal).is_none());
        assert!(parse_active_emote(&not).is_some());
    }

    #[test]
    fn parses_our_own_user() {
        let json = r#"{"id":"40030806","user":{"id":"7tv-me","emote_sets":[
            {"id":"main","flags":0},{"id":"personal","flags":4},{"id":"other","flags":4}]}}"#;
        assert_eq!(
            parse_own_user(json).unwrap(),
            Some(OwnUser {
                user_id: "7tv-me".into(),
                personal_emote_set_id: Some("personal".into()),
            })
        );
        let plain = parse_own_user(r#"{"user":{"id":"x","emote_sets":[{"id":"a","flags":1}]}}"#);
        assert_eq!(plain.unwrap().unwrap().personal_emote_set_id, None);
        assert_eq!(parse_own_user(r#"{"user":{"id":""}}"#).unwrap(), None);
        assert_eq!(parse_own_user("{}").unwrap(), None);
    }

    #[test]
    fn presence_body_matches_the_cpp() {
        assert_eq!(
            presence_payload("11148817"),
            serde_json::json!({"kind": 1, "data": {"id": "11148817", "platform": "TWITCH"}})
        );
        assert_eq!(
            PRESENCES_URL.replace("{}", "u1"),
            "https://7tv.io/v3/users/u1/presences"
        );
    }

    #[test]
    fn parses_channel_info() {
        let json = format!(
            r#"{{"id":"1","user":{{"id":"u1","connections":[{{"platform":"YOUTUBE"}},{{"platform":"TWITCH"}}]}},"emote_set":{{"id":"s1","emotes":[{{"id":"e1","name":"a","flags":0,"data":{{"name":"a","flags":0,"listed":true,"host":{{"url":"//x","files":{f}}}}}}}]}}}}"#,
            f = files()
        );
        let info = parse_channel_info(&json).unwrap().unwrap();
        assert_eq!(
            info,
            ChannelInfo {
                user_id: "u1".into(),
                emote_set_id: "s1".into(),
                twitch_connection_index: 1
            }
        );
        assert!(
            parse_channel_info(r#"{"emote_set":{"id":"s","emotes":[]}}"#)
                .unwrap()
                .is_none()
        );
        let (map, name) = parse_emote_set(&format!(
            r#"{{"id":"s2","name":"New set","emotes":[{{"id":"e1","name":"a","flags":0,"data":{{"name":"a","flags":0,"listed":true,"host":{{"url":"//x","files":{f}}}}}}}]}}"#,
            f = files()
        ))
        .unwrap();
        assert_eq!((map.len(), name.as_str()), (1, "New set"));
    }
}
