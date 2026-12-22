//! Third-party badges: Chatterino, FrankerFaceZ, BetterTTV and 7TV.
//!
//! Ported from `providers/chatterino/ChatterinoBadges.cpp`,
//! `providers/ffz/FfzBadges.cpp`, `providers/bttv/BttvBadges.cpp`,
//! `providers/seventv/SeventvBadges.cpp` and `util/BadgeRegistry.cpp`.
//! Chatterino and FFZ badges are loaded once at startup; BTTV and 7TV
//! badges arrive through their live update connections, so the registry
//! here only grows as those events come in.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use serde::Deserialize;
use serde_json::Value;

use crate::extra_badges::{self, FfzApEntry, UserBadges, WydiosBadges};
use crate::{FetchError, ImageSet, get_text};

pub const CHATTERINO_BADGES_URL: &str = "https://api.chatterino.com/badges";
pub const FFZ_BADGES_URL: &str = "https://api.frankerfacez.com/v1/badges/ids";

/// Where a badge comes from. Each source has its own "Visible badges"
/// setting (`MessageElementFlag::BadgeChatterino` and friends).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BadgeSource {
    Chatterino,
    Ffz,
    Bttv,
    SevenTv,
    /// FFZ:AP, Bluzyrino, JilChat, Wydios, BadgeHQ and Chatterino Homies
    /// (see [`crate::extra_badges`]).
    FfzAp,
    Bluzyrino,
    JilChat,
    Wydios,
    BadgeHq,
    HomiesSupporter,
    HomiesCustom,
    /// A channel's custom FFZ moderator badge, drawn instead of Twitch's
    /// (`ModBadgeElement`, `BadgeChannelAuthority`).
    FfzModerator,
    /// A channel's custom FFZ VIP badge (`VipBadgeElement`).
    FfzVip,
    /// The source channel of a shared chat message
    /// (`makeSharedChatBadge`), drawn before the Twitch badges.
    SharedChat,
    /// Another site's own badge, in that site's chat.
    Site(SiteBadge),
}

/// What another site's badge stands for, as Twitch's badges are grouped
/// for the "Visible badges" settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SiteBadge {
    /// The site's staff.
    GlobalAuthority,
    /// The streamer, moderators and VIPs.
    ChannelAuthority,
    /// Subscribers and members.
    Subscription,
    Vanity,
}

/// One badge (the `Emote` Chatterino keeps for it).
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalBadge {
    pub source: BadgeSource,
    /// What filters see in `author.external_badges`, e.g. `7tv:NNYS 2024`
    /// or `frankerfacez:developer`.
    pub name: String,
    pub id: String,
    pub images: ImageSet,
    /// A still version, for 7TV badges with `animateSevenTVBadges` off.
    pub static_images: Option<ImageSet>,
    pub tooltip: String,
    /// Drawn behind the image (FFZ badges' color, `#34AE0A` behind custom
    /// FFZ moderator badges). RGBA.
    pub background: Option<[u8; 4]>,
}

/// `ModBadgeElement`'s background.
pub const FFZ_MOD_BADGE_BACKGROUND: [u8; 4] = [0x34, 0xAE, 0x0A, 0xFF];

/// `BadgeRegistry`: badges known by ID, and who wears which. A user wears
/// at most one badge of a registry.
#[derive(Debug, Default)]
pub struct BadgeRegistry {
    known: HashMap<String, Arc<ExternalBadge>>,
    users: HashMap<String, Arc<ExternalBadge>>,
}

impl BadgeRegistry {
    /// `getBadge`.
    pub fn get(&self, user_id: &str) -> Option<&Arc<ExternalBadge>> {
        self.users.get(user_id)
    }

    /// `registerBadge`: remembers a badge (made by `make` the first time
    /// its ID is seen) and returns its ID.
    pub fn register(
        &mut self,
        id: String,
        make: impl FnOnce(&str) -> Option<ExternalBadge>,
    ) -> String {
        if !self.known.contains_key(&id)
            && let Some(badge) = make(&id)
        {
            self.known.insert(id.clone(), Arc::new(badge));
        }
        id
    }

    /// `assignBadgeToUser`: only badges registered before count.
    pub fn assign(&mut self, badge_id: &str, user_id: &str) {
        if let Some(badge) = self.known.get(badge_id) {
            self.users.insert(user_id.to_owned(), badge.clone());
        }
    }

    /// `clearBadgeFromUser`: only if the user still wears that badge.
    pub fn clear(&mut self, badge_id: &str, user_id: &str) {
        if self.users.get(user_id).is_some_and(|b| b.id == badge_id) {
            self.users.remove(user_id);
        }
    }

    pub fn is_known(&self, badge_id: &str) -> bool {
        self.known.contains_key(badge_id)
    }
}

/// `BttvBadges::createBadge`: the badge is identified by its URL, a 72px
/// image drawn at 18px.
pub fn bttv_badge(badge: &Value) -> Option<(String, ExternalBadge)> {
    let url = badge.get("url")?.as_str().filter(|u| !u.is_empty())?;
    let images = ImageSet {
        images: [
            Some(crate::Image {
                url: url.to_owned(),
                scale: 18.0 / 72.0,
            }),
            None,
            None,
        ],
        size: [18.0, 18.0],
        fit: false,
    };
    Some((
        url.to_owned(),
        ExternalBadge {
            source: BadgeSource::Bttv,
            name: "betterttv:pro".to_owned(),
            id: url.to_owned(),
            images,
            static_images: None,
            tooltip: "BTTV Pro".to_owned(),
            background: None,
        },
    ))
}

/// `SeventvBadges::createBadge`, from a `cosmetic.create` badge's data.
/// `None` without usable images.
pub fn seventv_badge(id: &str, data: &Value) -> Option<ExternalBadge> {
    let field = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    let (images, still) = crate::seventv::cosmetic_image_sets(data.get("host")?)?;
    Some(ExternalBadge {
        source: BadgeSource::SevenTv,
        name: format!("7tv:{}", field("name")),
        id: id.to_owned(),
        images,
        static_images: Some(still),
        tooltip: field("tooltip").to_owned(),
        background: None,
    })
}

/// `SeventvBadges::idForBadge`.
pub fn seventv_badge_id(data: &Value) -> String {
    data.get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Every badge that isn't Twitch's own, shared by all channels.
#[derive(Debug, Default)]
pub struct GlobalBadges {
    /// `ChatterinoBadges`: one badge per user.
    pub chatterino: HashMap<String, Arc<ExternalBadge>>,
    /// `FfzBadges`: badges by FFZ badge ID.
    pub ffz: HashMap<i64, Arc<ExternalBadge>>,
    /// FFZ badge IDs per user, in the order FFZ lists them.
    pub ffz_users: HashMap<String, Vec<i64>>,
    pub bttv: BadgeRegistry,
    pub seventv: BadgeRegistry,
    pub extra: ExtraBadges,
}

/// The lists of [`crate::extra_badges`], loaded only while their badge is
/// turned on.
#[derive(Debug, Default)]
pub struct ExtraBadges {
    pub ffzap: HashMap<String, FfzApEntry>,
    /// FFZ:AP badges made so far (every supporter has their own images).
    ffzap_made: Mutex<HashMap<String, Arc<ExternalBadge>>>,
    pub bluzyrino: UserBadges,
    pub jilchat: UserBadges,
    pub badgehq: UserBadges,
    pub homies_custom: UserBadges,
    pub homies_supporter: UserBadges,
    pub wydios: WydiosBadges,
}

impl ExtraBadges {
    fn ffzap_badge(&self, user_id: &str) -> Option<Arc<ExternalBadge>> {
        let entry = *self.ffzap.get(user_id)?;
        let mut made = self.ffzap_made.lock().ok()?;
        Some(
            made.entry(user_id.to_owned())
                .or_insert_with(|| Arc::new(extra_badges::ffzap_badge(user_id, entry)))
                .clone(),
        )
    }

    pub fn set_ffzap(&mut self, list: HashMap<String, FfzApEntry>) {
        self.ffzap = list;
        self.ffzap_made = Mutex::default();
    }

    pub fn set_users(&mut self, source: BadgeSource, users: UserBadges) {
        match source {
            BadgeSource::Bluzyrino => self.bluzyrino = users,
            BadgeSource::JilChat => self.jilchat = users,
            BadgeSource::BadgeHq => self.badgehq = users,
            BadgeSource::HomiesCustom => self.homies_custom = users,
            BadgeSource::HomiesSupporter => self.homies_supporter = users,
            _ => {}
        }
    }

    /// Empties one source's list (its badge was turned off).
    pub fn clear(&mut self, source: BadgeSource) {
        match source {
            BadgeSource::FfzAp => {
                self.ffzap = HashMap::new();
                self.ffzap_made = Mutex::default();
            }
            BadgeSource::Bluzyrino => self.bluzyrino = UserBadges::new(),
            BadgeSource::JilChat => self.jilchat = UserBadges::new(),
            BadgeSource::BadgeHq => self.badgehq = UserBadges::new(),
            BadgeSource::HomiesCustom => self.homies_custom = UserBadges::new(),
            BadgeSource::HomiesSupporter => self.homies_supporter = UserBadges::new(),
            _ => {}
        }
    }
}

/// [`GlobalBadges`] behind a lock, as the C++ singletons are: live
/// updates change it while channels read it.
pub type SharedBadges = Arc<RwLock<GlobalBadges>>;

impl GlobalBadges {
    /// The badges a message from `user_id` gets, in `makeIrcMessage`'s
    /// order: Chatterino, FFZ (global, then the channel's), BTTV, 7TV.
    pub fn for_user(
        &self,
        user_id: &str,
        channel: Option<&FfzChannelBadges>,
    ) -> Vec<Arc<ExternalBadge>> {
        let mut out = Vec::new();
        if user_id.is_empty() {
            return out;
        }
        let x = &self.extra;
        let list = |out: &mut Vec<Arc<ExternalBadge>>, map: &UserBadges| {
            out.extend(map.get(user_id).into_iter().flatten().cloned());
        };
        if let Some(b) = self.chatterino.get(user_id) {
            out.push(b.clone());
        }
        let ffz_ids = self.ffz_users.get(user_id).into_iter().flatten();
        let channel_ids = channel
            .and_then(|c| c.users.get(user_id))
            .into_iter()
            .flatten();
        out.extend(
            ffz_ids
                .chain(channel_ids)
                .filter_map(|id| self.ffz.get(id).cloned()),
        );
        out.extend(x.ffzap_badge(user_id));
        if let Some(b) = self.bttv.get(user_id) {
            out.push(b.clone());
        }
        list(&mut out, &x.bluzyrino);
        list(&mut out, &x.jilchat);
        out.extend(x.wydios.get(user_id));
        list(&mut out, &x.badgehq);
        if let Some(b) = self.seventv.get(user_id) {
            out.push(b.clone());
        }
        list(&mut out, &x.homies_custom);
        list(&mut out, &x.homies_supporter);
        out
    }

    /// Replaces the Chatterino badges with a fresh list.
    pub fn set_chatterino(&mut self, badges: HashMap<String, Arc<ExternalBadge>>) {
        self.chatterino = badges;
    }

    /// Replaces the FFZ badges with a fresh list.
    pub fn set_ffz(&mut self, list: FfzBadgeList) {
        self.ffz = list.badges;
        self.ffz_users = list.users;
    }
}

/// A channel's FFZ badges, from its room (`TwitchChannel::ffzChannelBadges`,
/// `ffzCustomModBadge`, `ffzCustomVipBadge`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FfzChannelBadges {
    /// FFZ badge IDs per user, given out by the channel.
    pub users: HashMap<String, Vec<i64>>,
    pub moderator: Option<Arc<ExternalBadge>>,
    pub vip: Option<Arc<ExternalBadge>>,
}

/// Parsed `GET /v1/badges/ids`.
#[derive(Debug, Default)]
pub struct FfzBadgeList {
    pub badges: HashMap<i64, Arc<ExternalBadge>>,
    pub users: HashMap<String, Vec<i64>>,
}

#[derive(Deserialize)]
struct FfzBadgesJson {
    #[serde(default)]
    badges: Vec<FfzBadgeJson>,
    #[serde(default)]
    users: HashMap<String, Vec<Value>>,
}

#[derive(Deserialize)]
struct FfzBadgeJson {
    id: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    width: Option<f32>,
    #[serde(default)]
    height: Option<f32>,
    #[serde(default)]
    urls: HashMap<String, Option<String>>,
}

/// `QColor(name)` for `#rgb`, `#rrggbb` and `#aarrggbb`.
pub fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    let hex = s.strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    match hex.len() {
        3 => {
            let n = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(|v| v * 17);
            Some([n(0)?, n(1)?, n(2)?, 255])
        }
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(2)?, byte(4)?, byte(6)?, byte(0)?]),
        _ => None,
    }
}

/// User IDs come as numbers, sometimes as strings.
fn user_id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `FfzBadges::load`.
pub fn parse_ffz_badges(json: &str) -> Result<FfzBadgeList, serde_json::Error> {
    let root: FfzBadgesJson = serde_json::from_str(json)?;
    let mut list = FfzBadgeList::default();
    for b in root.badges {
        let url = |scale: &str| {
            b.urls
                .get(scale)
                .cloned()
                .flatten()
                .map(|u| crate::ffz::parse_ffz_url(&u))
        };
        let badge = ExternalBadge {
            source: BadgeSource::Ffz,
            name: format!("frankerfacez:{}", b.name),
            id: b.id.to_string(),
            images: ImageSet::from_urls(
                [url("1"), url("2"), url("4")],
                [b.width.unwrap_or(18.0), b.height.unwrap_or(18.0)],
            ),
            static_images: None,
            tooltip: b.title,
            background: parse_hex_color(&b.color),
        };
        list.badges.insert(b.id, Arc::new(badge));
        for user in root.users.get(&b.id.to_string()).into_iter().flatten() {
            if let Some(user) = user_id(user) {
                let ids = list.users.entry(user).or_default();
                if !ids.contains(&b.id) {
                    ids.push(b.id);
                }
            }
        }
    }
    Ok(list)
}

#[derive(Deserialize)]
struct ChatterinoBadgesJson {
    #[serde(default)]
    badges: Vec<ChatterinoBadgeJson>,
}

#[derive(Deserialize)]
struct ChatterinoBadgeJson {
    #[serde(default)]
    tooltip: String,
    #[serde(default)]
    image1: Option<String>,
    #[serde(default)]
    image2: Option<String>,
    #[serde(default)]
    image3: Option<String>,
    #[serde(default)]
    users: Vec<Value>,
}

/// `ChatterinoBadges::loadChatterinoBadges`: badges by user ID.
pub fn parse_chatterino_badges(
    json: &str,
) -> Result<HashMap<String, Arc<ExternalBadge>>, serde_json::Error> {
    let root: ChatterinoBadgesJson = serde_json::from_str(json)?;
    let mut users = HashMap::new();
    for (index, b) in root.badges.into_iter().enumerate() {
        let badge = Arc::new(ExternalBadge {
            source: BadgeSource::Chatterino,
            name: format!("chatterino:{}", b.tooltip),
            id: index.to_string(),
            images: ImageSet::from_urls([b.image1, b.image2, b.image3], [18.0, 18.0]),
            static_images: None,
            tooltip: b.tooltip,
            background: None,
        });
        for user in &b.users {
            if let Some(user) = user_id(user) {
                users.insert(user, badge.clone());
            }
        }
    }
    Ok(users)
}

/// `parseAuthorityBadge`: a room's `mod_urls` or `vip_badge`. FFZ gives no
/// size, so 18x18 like a Twitch badge.
pub fn ffz_authority_badge(urls: &Value, tooltip: &str) -> Option<ExternalBadge> {
    let urls = urls.as_object().filter(|o| !o.is_empty())?;
    let url = |scale: &str| {
        urls.get(scale)
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .map(crate::ffz::parse_ffz_url)
    };
    let one = url("1");
    let (source, background) = if tooltip == "VIP" {
        (BadgeSource::FfzVip, None)
    } else {
        (BadgeSource::FfzModerator, Some(FFZ_MOD_BADGE_BACKGROUND))
    };
    Some(ExternalBadge {
        source,
        name: String::new(),
        id: one.clone().unwrap_or_default(),
        images: ImageSet::from_urls([one, url("2"), url("4")], [18.0, 18.0]),
        static_images: None,
        tooltip: tooltip.to_owned(),
        background,
    })
}

/// `parseChannelBadges`: a room's `user_badge_ids`.
pub fn ffz_channel_user_badges(root: &Value) -> HashMap<String, Vec<i64>> {
    let mut users: HashMap<String, Vec<i64>> = HashMap::new();
    let Some(root) = root.as_object() else {
        return users;
    };
    for (badge, ids) in root {
        let Ok(badge) = badge.parse::<i64>() else {
            continue;
        };
        for user in ids.as_array().into_iter().flatten() {
            if let Some(user) = user_id(user) {
                users.entry(user).or_default().push(badge);
            }
        }
    }
    users
}

pub async fn fetch_chatterino_badges(
    client: &reqwest::Client,
) -> Result<HashMap<String, Arc<ExternalBadge>>, FetchError> {
    Ok(parse_chatterino_badges(
        &get_text(client, CHATTERINO_BADGES_URL, |r| r).await?,
    )?)
}

pub async fn fetch_ffz_badges(client: &reqwest::Client) -> Result<FfzBadgeList, FetchError> {
    Ok(parse_ffz_badges(
        &get_text(client, FFZ_BADGES_URL, |r| r).await?,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_chatterino_badges() {
        let users = parse_chatterino_badges(
            r#"{"badges":[{"tooltip":"Chatterino Developer","image1":"a1","image2":"a2","image3":"a3","users":["11","12"]},
                          {"tooltip":"Chatterino Top donator","image1":"b1","users":[13]}]}"#,
        )
        .unwrap();
        assert_eq!(users["11"].tooltip, "Chatterino Developer");
        assert_eq!(users["11"].name, "chatterino:Chatterino Developer");
        assert!(Arc::ptr_eq(&users["11"], &users["12"]));
        assert_eq!(users["13"].images.images[0].as_ref().unwrap().url, "b1");
        assert_eq!(users["13"].source, BadgeSource::Chatterino);
    }

    #[test]
    fn parses_ffz_badges() {
        let list = parse_ffz_badges(
            r##"{"badges":[{"id":2,"name":"bot","title":"Bot","color":"#595959","urls":{"1":"//cdn.frankerfacez.com/badge/2/1","2":"https://cdn.frankerfacez.com/badge/2/2","4":null}},
                           {"id":3,"name":"supporter","title":"FFZ Supporter","color":"#755000"}],
                "users":{"2":[100,"101"],"3":[100]}}"##,
        )
        .unwrap();
        let bot = &list.badges[&2];
        assert_eq!(bot.name, "frankerfacez:bot");
        assert_eq!(bot.tooltip, "Bot");
        assert_eq!(bot.background, Some([0x59, 0x59, 0x59, 255]));
        assert_eq!(
            bot.images.images[0].as_ref().unwrap().url,
            "https://cdn.frankerfacez.com/badge/2/1"
        );
        assert!(bot.images.images[2].is_none());
        assert_eq!(list.users["100"], vec![2, 3]);
        assert_eq!(list.users["101"], vec![2]);
    }

    #[test]
    fn badges_for_a_user_come_in_order() {
        let mut g = GlobalBadges::default();
        g.set_chatterino(
            parse_chatterino_badges(r#"{"badges":[{"tooltip":"Dev","image1":"c","users":["1"]}]}"#)
                .unwrap(),
        );
        g.set_ffz(
            parse_ffz_badges(r##"{"badges":[{"id":2,"name":"bot","title":"Bot","color":"#fff"},{"id":5,"name":"x","title":"X"}],"users":{"2":[1]}}"##)
                .unwrap(),
        );
        let id = g.bttv.register("https://bttv/pro.png".into(), |_| {
            bttv_badge(&json!({"url": "https://bttv/pro.png"})).map(|(_, b)| b)
        });
        g.bttv.assign(&id, "1");
        let data = json!({"id":"b7","name":"NNYS 2024","tooltip":"7TV NNYS 2024","host":{"url":"//cdn.7tv.app/badge/b7","files":[
            {"name":"1x.webp","static_name":"1x_static.webp","width":18,"height":18,"format":"WEBP"},
            {"name":"2x.webp","static_name":"2x_static.webp","width":36,"height":36,"format":"WEBP"}]}});
        let id = g
            .seventv
            .register(seventv_badge_id(&data), |id| seventv_badge(id, &data));
        g.seventv.assign(&id, "1");
        let channel = FfzChannelBadges {
            users: HashMap::from([("1".to_owned(), vec![5])]),
            ..FfzChannelBadges::default()
        };

        let names: Vec<String> = g
            .for_user("1", Some(&channel))
            .iter()
            .map(|b| b.name.clone())
            .collect();
        assert_eq!(
            names,
            [
                "chatterino:Dev",
                "frankerfacez:bot",
                "frankerfacez:x",
                "betterttv:pro",
                "7tv:NNYS 2024"
            ]
        );
        assert!(g.for_user("2", None).is_empty());
        assert!(g.for_user("", None).is_empty());

        let seventv = g.seventv.get("1").unwrap();
        assert_eq!(seventv.tooltip, "7TV NNYS 2024");
        assert_eq!(
            seventv.images.images[0].as_ref().unwrap().url,
            "https://cdn.7tv.app/badge/b7/1x.webp"
        );
        assert_eq!(
            seventv.static_images.as_ref().unwrap().images[1]
                .as_ref()
                .unwrap()
                .url,
            "https://cdn.7tv.app/badge/b7/2x_static.webp"
        );
        let bttv = g.bttv.get("1").unwrap();
        assert_eq!(bttv.tooltip, "BTTV Pro");
        assert_eq!(bttv.images.images[0].as_ref().unwrap().scale, 0.25);
    }

    #[test]
    fn registry_assigns_and_clears() {
        let mut r = BadgeRegistry::default();
        // Unknown badges can't be assigned.
        r.assign("a", "u");
        assert!(r.get("u").is_none());
        let make = |id: &str| -> Option<ExternalBadge> {
            Some(ExternalBadge {
                source: BadgeSource::SevenTv,
                name: id.to_owned(),
                id: id.to_owned(),
                images: ImageSet::from_urls([None, None, None], [18.0, 18.0]),
                static_images: None,
                tooltip: String::new(),
                background: None,
            })
        };
        r.register("a".into(), make);
        r.register("b".into(), make);
        r.assign("a", "u");
        assert_eq!(r.get("u").unwrap().id, "a");
        // Clearing another badge leaves it alone.
        r.clear("b", "u");
        assert_eq!(r.get("u").unwrap().id, "a");
        r.assign("b", "u");
        assert_eq!(r.get("u").unwrap().id, "b");
        r.clear("b", "u");
        assert!(r.get("u").is_none());
        // Bad images: not registered.
        r.register("c".into(), |_| None);
        assert!(!r.is_known("c"));
    }

    #[test]
    fn parses_room_badges() {
        let m = ffz_authority_badge(&json!({"1":"//cdn/mod/1","2":"//cdn/mod/2"}), "Moderator")
            .unwrap();
        assert_eq!(m.source, BadgeSource::FfzModerator);
        assert_eq!(m.background, Some(FFZ_MOD_BADGE_BACKGROUND));
        assert_eq!(
            m.images.images[1].as_ref().unwrap().url,
            "https://cdn/mod/2"
        );
        let v = ffz_authority_badge(&json!({"1":"//cdn/vip/1"}), "VIP").unwrap();
        assert_eq!(v.source, BadgeSource::FfzVip);
        assert!(v.background.is_none());
        assert!(ffz_authority_badge(&json!({}), "VIP").is_none());
        assert!(ffz_authority_badge(&Value::Null, "VIP").is_none());

        let users = ffz_channel_user_badges(&json!({"3":[1,"2"],"x":[1]}));
        assert_eq!(users["1"], vec![3]);
        assert_eq!(users["2"], vec![3]);
    }

    #[test]
    fn parses_colors() {
        assert_eq!(parse_hex_color("#34AE0A"), Some([0x34, 0xAE, 0x0A, 255]));
        assert_eq!(parse_hex_color("#fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_hex_color("#80ff0000"), Some([255, 0, 0, 0x80]));
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("red"), None);
    }
}
