//! More third-party badges: FFZ:AP, Bluzyrino, JilChat, Wydios, BadgeHQ and
//! Chatterino Homies.
//!
//! Ported from Moltorino's `providers/ffzap/FfzApBadges.cpp`,
//! `bluzyrino/BluzyrinoBadges.cpp`, `jilchat/JilChatBadges.cpp`,
//! `wydios/WydiosBadges.cpp`, `badgehq/BadgeHQBadges.cpp` and
//! `homies/HomiesBadges.cpp`. Each service has its own public list; the
//! lists only load while the badge is turned on in the settings.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::badges::{BadgeSource, ExternalBadge, parse_hex_color};
use crate::{FetchError, ImageSet, get_text};

pub const FFZ_AP_URL: &str = "https://api.ffzap.com/v1/supporters";
pub const BLUZYRINO_URL: &str = "https://bluzyrino-badge-registry.blu901-55.workers.dev/v1/badges";
pub const JIL_CHAT_URL: &str = "https://api.jil.chat/v1/badges";
pub const WYDIOS_URL: &str = "https://api.wydios.de/user/get";
pub const BADGE_HQ_URL: &str = "https://www.badgehq.xyz/api/v1/badges";
pub const HOMIES_URL: &str = "https://chatterinohomies.com/api/badges/list";
pub const HOMIES_EXTRA_URLS: [&str; 2] = [
    "https://itzalex.github.io/badges",
    "https://itzalex.github.io/badges2",
];

const BADGE_HQ_ORIGIN: &str = "https://www.badgehq.xyz";
const BLUZYRINO_HOST: &str = "bluzyrino-badge-registry.blu901-55.workers.dev";
/// Lists refresh this often, as in Moltorino.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// A user wears at most this many badges of one list.
const MAX_PER_USER: usize = 4;
/// Largest list we accept (Moltorino's limits).
const MAX_USERS: usize = 200_000;

/// Badges per Twitch user ID.
pub type UserBadges = HashMap<String, Vec<Arc<ExternalBadge>>>;

/// A Twitch user ID: digits, no leading zero, at most 20.
fn valid_user_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 20
        && !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn badge(
    source: BadgeSource,
    name: String,
    id: String,
    images: ImageSet,
    tooltip: String,
) -> ExternalBadge {
    ExternalBadge {
        source,
        name,
        id,
        images,
        static_images: None,
        tooltip,
        background: None,
    }
}

/// Images from 1x, 2x and 4x URLs, drawn at 18 pixels.
fn images(urls: [&str; 3]) -> ImageSet {
    let url = |u: &str| (!u.is_empty()).then(|| u.to_owned());
    ImageSet::from_urls([url(urls[0]), url(urls[1]), url(urls[2])], [18.0, 18.0])
}

// ---- FFZ:AP -------------------------------------------------------------

/// What FFZ:AP's list says about one supporter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfzApEntry {
    pub color: Option<[u8; 4]>,
}

/// `specialBadgeNames`.
fn ffzap_tooltip(user_id: &str) -> &'static str {
    match user_id {
        "26964566" => "FFZ:AP Developer",
        "11819690" | "36442149" | "29519423" | "22025290" | "4867723" => "FFZ:AP Helper",
        _ => "FFZ:AP Supporter",
    }
}

/// `jsonBool`: a bool, a number or "1"/"true".
fn json_bool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => {
            let s = s.trim();
            s == "1" || s.eq_ignore_ascii_case("true")
        }
        _ => false,
    }
}

/// `FfzApBadges::applyPayload`: the supporters by user ID. Empty lists
/// don't count (they'd wipe the old one).
pub fn parse_ffzap(json: &str) -> Option<HashMap<String, FfzApEntry>> {
    let list: Vec<Value> = serde_json::from_str(json)
        .ok()
        .filter(|l: &Vec<Value>| l.len() <= 5000)?;
    let mut out = HashMap::new();
    for entry in &list {
        let id = match entry.get("id") {
            Some(Value::String(s)) => s.trim().to_owned(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let color = json_bool(entry.get("badge_is_colored"))
            .then(|| parse_hex_color(str_of(entry, "badge_color")))
            .flatten();
        out.insert(id, FfzApEntry { color });
    }
    (!out.is_empty()).then_some(out)
}

/// `makeBadgeEmote`: one badge per supporter, its images named by user.
pub fn ffzap_badge(user_id: &str, entry: FfzApEntry) -> ExternalBadge {
    let tooltip = ffzap_tooltip(user_id);
    let base = format!("https://api.ffzap.com/v1/user/badge/{user_id}");
    let mut b = badge(
        BadgeSource::FfzAp,
        format!("ffzap:{tooltip}"),
        format!("ffzap:{user_id}"),
        images([
            &format!("{base}/1"),
            &format!("{base}/2"),
            &format!("{base}/3"),
        ]),
        tooltip.to_owned(),
    );
    b.background = entry.color;
    b
}

// ---- Bluzyrino ----------------------------------------------------------

fn bluzyrino_url_ok(url: &str) -> bool {
    url.len() <= 2048
        && url
            .strip_prefix("https://")
            .and_then(|rest| rest.strip_prefix(BLUZYRINO_HOST))
            .is_some_and(|path| path.starts_with("/badges/"))
}

/// `BluzyrinoBadges::applyPayload`: a catalog of badges and who has which.
/// A user wears the first catalog badge they have.
pub fn parse_bluzyrino(json: &str) -> Option<UserBadges> {
    let root: Value = serde_json::from_str(json).ok()?;
    if root.get("version")?.as_i64()? != 1 {
        return None;
    }
    let catalog = root.get("catalog")?.as_array()?;
    let assignments = root.get("badges")?.as_array()?;
    if catalog.len() > 128 || assignments.len() > catalog.len() {
        return None;
    }
    let mut badges: Vec<Arc<ExternalBadge>> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for entry in catalog {
        let id = str_of(entry, "id");
        let tooltip = str_of(entry, "tooltip");
        let urls = ["image_url_1x", "image_url_2x", "image_url_4x"].map(|k| str_of(entry, k));
        if id.is_empty()
            || id.len() > 64
            || tooltip.is_empty()
            || tooltip.len() > 256
            || !urls.iter().all(|u| bluzyrino_url_ok(u))
            || index.insert(id, badges.len()).is_some()
        {
            return None;
        }
        badges.push(Arc::new(badge(
            BadgeSource::Bluzyrino,
            format!("bluzyrino:{id}"),
            urls[0].to_owned(),
            images(urls),
            tooltip.to_owned(),
        )));
    }
    let mut best: HashMap<String, usize> = HashMap::new();
    let mut total = 0;
    for assignment in assignments {
        let i = *index.get(str_of(assignment, "id"))?;
        for user in assignment.get("users")?.as_array()? {
            let user = user.as_str().unwrap_or_default();
            total += 1;
            if total > 50_000 || !valid_user_id(user) {
                return None;
            }
            let slot = best.entry(user.to_owned()).or_insert(i);
            *slot = (*slot).min(i);
        }
    }
    Some(
        best.into_iter()
            .map(|(user, i)| (user, vec![badges[i].clone()]))
            .collect(),
    )
}

// ---- JilChat ------------------------------------------------------------

/// A https image on `jil.chat` or one of its subdomains.
fn jilchat_url_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    url.len() <= 2048
        && !host.contains(['@', ':'])
        && !url.contains('#')
        && (host.eq_ignore_ascii_case("jil.chat")
            || host.to_ascii_lowercase().ends_with(".jil.chat"))
}

/// `JilChatBadges::applyPayload`.
pub fn parse_jilchat(json: &str) -> Option<UserBadges> {
    let list: Vec<Value> = serde_json::from_str(json).ok()?;
    let mut users = UserBadges::new();
    let mut total = 0;
    for entry in &list {
        let id = str_of(entry, "id");
        let slug = str_of(entry, "slug");
        let name = str_of(entry, "name");
        let image = str_of(entry, "image_url");
        if id.is_empty()
            || id.len() > 64
            || slug.len() > 64
            || name.is_empty()
            || name.len() > 256
            || !jilchat_url_ok(image)
        {
            continue;
        }
        // One high-resolution image per badge, drawn at 18 pixels
        // (`Image::fromAutoscaledUrl`): treat it as a 4x image.
        let images = ImageSet {
            images: [
                None,
                None,
                Some(crate::Image {
                    url: image.to_owned(),
                    scale: 0.25,
                }),
            ],
            size: [18.0, 18.0],
            fit: false,
        };
        let b = Arc::new(badge(
            BadgeSource::JilChat,
            format!("jilchat:{}", if slug.is_empty() { id } else { slug }),
            id.to_owned(),
            images,
            name.to_owned(),
        ));
        for user in entry
            .get("users")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let twitch_id = str_of(user, "twitch_id");
            if !valid_user_id(twitch_id) {
                continue;
            }
            total += 1;
            if total > MAX_USERS {
                return None;
            }
            let owned = users.entry(twitch_id.to_owned()).or_default();
            if owned.len() < MAX_PER_USER {
                owned.push(b.clone());
            }
        }
    }
    Some(users)
}

// ---- BadgeHQ ------------------------------------------------------------

/// `imageUrl`: only the path of a `/badges/` image is kept and loaded
/// from BadgeHQ itself.
fn badgehq_url(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > 2048 {
        return None;
    }
    let path = match value.split_once("://") {
        Some((_, rest)) => &rest[rest.find('/')?..],
        None => value,
    };
    path.starts_with("/badges/")
        .then(|| format!("{BADGE_HQ_ORIGIN}{path}"))
}

/// `BadgeHQBadges::applyPayload`.
pub fn parse_badgehq(json: &str) -> Option<UserBadges> {
    let root: Value = serde_json::from_str(json).ok()?;
    let badges = root.get("badges")?.as_array()?;
    let users = root.get("users")?.as_object()?;
    let mut by_id: HashMap<&str, Arc<ExternalBadge>> = HashMap::new();
    for entry in badges {
        let id = str_of(entry, "id");
        let tooltip = str_of(entry, "tooltip");
        let imgs = entry.get("images").unwrap_or(&Value::Null);
        let Some(one) = badgehq_url(str_of(imgs, "1x")) else {
            continue;
        };
        if id.is_empty() || id.len() > 64 || tooltip.is_empty() || tooltip.len() > 256 {
            continue;
        }
        let url = |key| badgehq_url(str_of(imgs, key)).unwrap_or_default();
        by_id.insert(
            id,
            Arc::new(badge(
                BadgeSource::BadgeHq,
                format!("badgehq:{id}"),
                id.to_owned(),
                images([&one, &url("2x"), &url("3x")]),
                tooltip.to_owned(),
            )),
        );
    }
    let mut out = UserBadges::new();
    let mut total = 0;
    for (user, value) in users {
        if !valid_user_id(user) {
            continue;
        }
        for id in value
            .get("badges")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(b) = id.as_str().and_then(|id| by_id.get(id)) else {
                continue;
            };
            total += 1;
            if total > MAX_USERS {
                return None;
            }
            let owned = out.entry(user.clone()).or_default();
            if owned.len() < MAX_PER_USER {
                owned.push(b.clone());
            }
        }
    }
    Some(out)
}

// ---- Homies -------------------------------------------------------------

/// `extractBadgesArray`: `{"badges": [...]}` or a bare array.
fn homies_array(json: &str) -> Option<Vec<Value>> {
    match serde_json::from_str::<Value>(json).ok()? {
        Value::Array(list) => Some(list),
        Value::Object(mut o) => match o.remove("badges")? {
            Value::Array(list) => Some(list),
            _ => None,
        },
        _ => None,
    }
}

/// `scaledBadgeImageUrl`: Homies' images are `…/18.webp`, `…/36.webp`.
fn homies_scaled(url: &str, size: u32) -> String {
    match url.rfind("/18.") {
        Some(at) => format!("{}/{size}.{}", &url[..at], &url[at + 4..]),
        None => String::new(),
    }
}

fn homies_badge(source: BadgeSource, name: &str, entry: &Value) -> Option<ExternalBadge> {
    let one = str_of(entry, "image1").trim();
    if one.is_empty() {
        return None;
    }
    let tooltip = str_of(entry, "tooltip").trim();
    let name = match name.trim() {
        "" if tooltip.is_empty() => "badge",
        "" => tooltip,
        n => n,
    };
    let pick = |key: &str, size| match str_of(entry, key).trim() {
        "" => homies_scaled(one, size),
        given => given.to_owned(),
    };
    Some(badge(
        source,
        format!("homies:{name}"),
        one.to_owned(),
        images([one, &pick("image2", 36), &pick("image3", 72)]),
        tooltip.to_owned(),
    ))
}

/// `storeUserCentricBadges`: Homies' own list, one entry per user.
pub fn parse_homies_custom(json: &str) -> Option<UserBadges> {
    let mut out = UserBadges::new();
    for entry in homies_array(json)? {
        let user = str_of(&entry, "userId").trim();
        if !valid_user_id(user) {
            continue;
        }
        if let Some(b) = homies_badge(BadgeSource::HomiesCustom, user, &entry) {
            out.insert(user.to_owned(), vec![Arc::new(b)]);
        }
    }
    Some(out)
}

/// `storeBadgeCentricBadges`: the Homies supporter lists, a badge with the
/// users who have it.
pub fn parse_homies_supporter(json: &str) -> Option<UserBadges> {
    let mut out = UserBadges::new();
    for entry in homies_array(json)? {
        let Some(b) = homies_badge(
            BadgeSource::HomiesSupporter,
            str_of(&entry, "tooltip"),
            &entry,
        ) else {
            continue;
        };
        let b = Arc::new(b);
        for user in entry
            .get("users")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let user = user.as_str().unwrap_or_default().trim();
            if valid_user_id(user) {
                out.insert(user.to_owned(), vec![b.clone()]);
            }
        }
    }
    Some(out)
}

// ---- Wydios -------------------------------------------------------------

/// What Wydios said about one user, and when.
#[derive(Debug)]
struct WydiosEntry {
    badge: Option<Arc<ExternalBadge>>,
    asked: Instant,
    /// Answered (a wearer, or "no account").
    done: bool,
}

/// Wydios has no list: each chatter is looked up once, then again every
/// half hour (`WydiosBadges::getBadges`).
#[derive(Debug, Default)]
pub struct WydiosBadges {
    users: Mutex<HashMap<String, WydiosEntry>>,
    /// Where lookups go; `None` while Wydios badges are off.
    requests: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
}

impl WydiosBadges {
    pub fn set_requests(&self, tx: Option<tokio::sync::mpsc::UnboundedSender<String>>) {
        if let Ok(mut r) = self.requests.lock() {
            *r = tx;
        }
    }

    /// The badge we know for `user_id`, asking Wydios if it's time.
    pub fn get(&self, user_id: &str) -> Option<Arc<ExternalBadge>> {
        if !valid_user_id(user_id) {
            return None;
        }
        let tx = self.requests.lock().ok()?.clone()?;
        let mut users = self.users.lock().ok()?;
        let now = Instant::now();
        let stale = |e: &WydiosEntry| {
            now.duration_since(e.asked)
                >= if e.done {
                    REFRESH_INTERVAL
                } else {
                    Duration::from_secs(60)
                }
        };
        match users.get_mut(user_id) {
            Some(e) if !stale(e) => e.badge.clone(),
            Some(e) => {
                e.asked = now;
                let _ = tx.send(user_id.to_owned());
                e.badge.clone()
            }
            None => {
                users.insert(
                    user_id.to_owned(),
                    WydiosEntry {
                        badge: None,
                        asked: now,
                        done: false,
                    },
                );
                let _ = tx.send(user_id.to_owned());
                None
            }
        }
    }

    /// Stores an answer (`applyPayload`).
    pub fn set(&self, user_id: &str, badge: Option<Arc<ExternalBadge>>) {
        if let Ok(mut users) = self.users.lock() {
            users.insert(
                user_id.to_owned(),
                WydiosEntry {
                    badge,
                    asked: Instant::now(),
                    done: true,
                },
            );
        }
    }
}

fn wydios_url_ok(url: &str) -> bool {
    url.len() <= 2048
        && url
            .strip_prefix("https://api.wydios.de")
            .is_some_and(|rest| rest.starts_with('/') && !rest.contains('#'))
}

/// `WydiosBadges::applyPayload`: `Ok(None)` for a user without an account
/// or badge, `Err` for an answer that makes no sense.
#[allow(clippy::result_unit_err)]
pub fn parse_wydios(json: &str) -> Result<Option<ExternalBadge>, ()> {
    let root: Value = serde_json::from_str(json).map_err(|_| ())?;
    let data = root.get("data").unwrap_or(&Value::Null);
    if root.get("error").and_then(Value::as_bool).unwrap_or(false) {
        return if str_of(data, "code") == "USER_NOT_FOUND" {
            Ok(None)
        } else {
            Err(())
        };
    }
    let user = data
        .get("user")
        .filter(|u| u.as_object().is_some_and(|o| !o.is_empty()))
        .ok_or(())?;
    let b = match user.get("badge") {
        Some(Value::Object(_)) => user.get("badge").unwrap(),
        Some(Value::Null) | None => return Ok(None),
        _ => return Err(()),
    };
    let id = match b.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let (slug, name, description) = (
        str_of(b, "slug"),
        str_of(b, "name"),
        str_of(b, "description"),
    );
    let urls = b.get("urls").unwrap_or(&Value::Null);
    let urls = ["18", "36", "72"].map(|k| str_of(urls, k));
    if id.is_empty()
        || id.len() > 64
        || slug.is_empty()
        || slug.len() > 64
        || name.is_empty()
        || name.len() > 256
        || description.len() > 1024
        || !urls.iter().all(|u| wydios_url_ok(u))
    {
        return Ok(None);
    }
    Ok(Some(badge(
        BadgeSource::Wydios,
        format!("wydios:{slug}"),
        id,
        images(urls),
        description.to_owned(),
    )))
}

pub async fn fetch_wydios(
    client: &reqwest::Client,
    user_id: &str,
) -> Result<Option<ExternalBadge>, FetchError> {
    let url = format!("{WYDIOS_URL}?platform=twitch&platform_id={user_id}");
    let body = get_text(client, &url, |r| r.header("Accept", "application/json")).await?;
    parse_wydios(&body).map_err(|()| FetchError::NotFound)
}

// ---- Fetching -----------------------------------------------------------

async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String, FetchError> {
    get_text(client, url, |r| {
        r.header("Accept", "application/json")
            .timeout(Duration::from_secs(8))
    })
    .await
}

pub async fn fetch_ffzap(
    client: &reqwest::Client,
) -> Result<HashMap<String, FfzApEntry>, FetchError> {
    parse_ffzap(&fetch_text(client, FFZ_AP_URL).await?).ok_or(FetchError::NotFound)
}

pub async fn fetch_bluzyrino(client: &reqwest::Client) -> Result<UserBadges, FetchError> {
    parse_bluzyrino(&fetch_text(client, BLUZYRINO_URL).await?).ok_or(FetchError::NotFound)
}

pub async fn fetch_jilchat(client: &reqwest::Client) -> Result<UserBadges, FetchError> {
    parse_jilchat(&fetch_text(client, JIL_CHAT_URL).await?).ok_or(FetchError::NotFound)
}

pub async fn fetch_badgehq(client: &reqwest::Client) -> Result<UserBadges, FetchError> {
    parse_badgehq(&fetch_text(client, BADGE_HQ_URL).await?).ok_or(FetchError::NotFound)
}

pub async fn fetch_homies_custom(client: &reqwest::Client) -> Result<UserBadges, FetchError> {
    parse_homies_custom(&fetch_text(client, HOMIES_URL).await?).ok_or(FetchError::NotFound)
}

/// Both supporter lists, the second one's badges after the first's.
pub async fn fetch_homies_supporter(client: &reqwest::Client) -> Result<UserBadges, FetchError> {
    let mut out = UserBadges::new();
    let mut any = false;
    for url in HOMIES_EXTRA_URLS {
        if let Ok(text) = fetch_text(client, url).await
            && let Some(list) = parse_homies_supporter(&text)
        {
            any = true;
            for (user, mut badges) in list {
                out.entry(user).or_default().append(&mut badges);
            }
        }
    }
    if any {
        Ok(out)
    } else {
        Err(FetchError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffzap_supporters_get_colors_and_names() {
        let list = parse_ffzap(
            r##"[{"id":"26964566","badge_is_colored":1,"badge_color":"#ff0000"},
                 {"id":"5","badge_is_colored":"false","badge_color":"#00ff00"},
                 {"id":"x1"}]"##,
        )
        .unwrap();
        assert_eq!(list.len(), 2);
        let dev = ffzap_badge("26964566", list["26964566"]);
        assert_eq!(dev.tooltip, "FFZ:AP Developer");
        assert_eq!(dev.background, Some([255, 0, 0, 255]));
        assert_eq!(
            dev.images.images[1].as_ref().unwrap().url,
            "https://api.ffzap.com/v1/user/badge/26964566/2"
        );
        let plain = ffzap_badge("5", list["5"]);
        assert_eq!(plain.tooltip, "FFZ:AP Supporter");
        assert_eq!(plain.background, None);
        assert!(parse_ffzap("[]").is_none());
    }

    #[test]
    fn bluzyrino_users_wear_their_first_catalog_badge() {
        let u = |n: &str| format!("https://{BLUZYRINO_HOST}/badges/{n}.png");
        let json = format!(
            r#"{{"version":1,"catalog":[
                {{"id":"a","tooltip":"A","image_url_1x":"{}","image_url_2x":"{}","image_url_4x":"{}"}},
                {{"id":"b","tooltip":"B","image_url_1x":"{}","image_url_2x":"{}","image_url_4x":"{}"}}],
              "badges":[{{"id":"a","users":["10"]}},{{"id":"b","users":["10","20"]}}]}}"#,
            u("a1"),
            u("a2"),
            u("a4"),
            u("b1"),
            u("b2"),
            u("b4")
        );
        let users = parse_bluzyrino(&json).unwrap();
        assert_eq!(users["10"][0].tooltip, "A");
        assert_eq!(users["20"][0].name, "bluzyrino:b");
        assert!(
            parse_bluzyrino(&json.replace("workers.dev/badges/a1", "evil.example/badges/a1"))
                .is_none()
        );
        assert!(parse_bluzyrino(&json.replace("\"version\":1", "\"version\":2")).is_none());
    }

    #[test]
    fn jilchat_badges_come_from_jil_chat_only() {
        let users = parse_jilchat(
            r#"[{"id":"1","slug":"og","name":"OG","image_url":"https://cdn.jil.chat/b/og.png","users":[{"twitch_id":"7"},{"twitch_id":"x"}]},
                {"id":"2","slug":"bad","name":"Bad","image_url":"https://jil.chat.evil.com/b.png","users":[{"twitch_id":"7"}]}]"#,
        )
        .unwrap();
        assert_eq!(users["7"].len(), 1);
        assert_eq!(users["7"][0].name, "jilchat:og");
        assert!(!users.contains_key("x"));
    }

    #[test]
    fn badgehq_images_load_from_badgehq() {
        let users = parse_badgehq(
            r#"{"badges":[{"id":"b1","tooltip":"Hi","images":{"1x":"https://other.example/badges/b1.png","2x":"/badges/b1@2x.png"}},
                          {"id":"b2","tooltip":"No","images":{"1x":"https://other.example/x.png"}}],
                "users":{"12":{"badges":["b1","b2","nope"]}}}"#,
        )
        .unwrap();
        assert_eq!(users["12"].len(), 1);
        let b = &users["12"][0];
        assert_eq!(
            b.images.images[0].as_ref().unwrap().url,
            "https://www.badgehq.xyz/badges/b1.png"
        );
        assert_eq!(
            b.images.images[1].as_ref().unwrap().url,
            "https://www.badgehq.xyz/badges/b1@2x.png"
        );
        assert!(b.images.images[2].is_none());
    }

    #[test]
    fn homies_lists_derive_image_sizes() {
        let custom = parse_homies_custom(
            r#"{"badges":[{"userId":"42","image1":"https://cdn.chatterinohomies.com/badges/x/18.webp","tooltip":"Mine"}]}"#,
        )
        .unwrap();
        let b = &custom["42"][0];
        assert_eq!(b.source, BadgeSource::HomiesCustom);
        assert_eq!(
            b.images.images[1].as_ref().unwrap().url,
            "https://cdn.chatterinohomies.com/badges/x/36.webp"
        );
        assert_eq!(
            b.images.images[2].as_ref().unwrap().url,
            "https://cdn.chatterinohomies.com/badges/x/72.webp"
        );
        let supporters = parse_homies_supporter(
            r#"[{"tooltip":"Supporter","image1":"https://a/18.webp","image2":"https://a/36.webp","image3":"https://a/72.webp","users":["1","2"]}]"#,
        )
        .unwrap();
        assert_eq!(supporters["2"][0].source, BadgeSource::HomiesSupporter);
        assert_eq!(supporters["1"][0].name, "homies:Supporter");
    }

    #[test]
    fn wydios_answers() {
        assert_eq!(
            parse_wydios(r#"{"error":true,"data":{"code":"USER_NOT_FOUND"}}"#),
            Ok(None)
        );
        assert!(parse_wydios(r#"{"error":true,"data":{"code":"OTHER"}}"#).is_err());
        let b = parse_wydios(
            r#"{"data":{"user":{"badge":{"id":3,"slug":"s","name":"N","description":"Desc","urls":{"18":"https://api.wydios.de/a","36":"https://api.wydios.de/b","72":"https://api.wydios.de/c"}}}}}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(b.tooltip, "Desc");
        assert_eq!(b.name, "wydios:s");
        assert_eq!(
            parse_wydios(r#"{"data":{"user":{"badge":null,"name":"x"}}}"#),
            Ok(None)
        );
    }

    #[test]
    fn wydios_asks_once_per_user() {
        let w = WydiosBadges::default();
        assert!(w.get("5").is_none(), "off until a request channel is set");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        w.set_requests(Some(tx));
        assert!(w.get("5").is_none());
        assert!(w.get("5").is_none());
        assert_eq!(rx.try_recv().unwrap(), "5");
        assert!(rx.try_recv().is_err());
        w.set("5", None);
        assert!(w.get("not a number").is_none());
    }
}
