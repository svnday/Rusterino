//! The IVR API, which the user card asks for a user's sub age, and
//! Technorino's mod, VIP, founder and role lookups for any channel.
//!
//! Ported from `src/providers/IvrApi.cpp` and `IvrApi.hpp` (chatterino7 and
//! Technorino).

use serde_json::Value;

use crate::{FetchError, get_text};

const BASE_URL: &str = "https://api.ivr.fi/v2/";

/// `IvrSubage`: how long a user has been subscribed to a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subage {
    pub is_sub_hidden: bool,
    pub is_subbed: bool,
    pub sub_tier: String,
    pub total_sub_months: i64,
}

impl Subage {
    pub fn from_json(root: &Value) -> Self {
        let meta = root.get("meta").filter(|m| !m.is_null());
        Self {
            is_sub_hidden: root
                .get("statusHidden")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_subbed: meta.is_some(),
            sub_tier: meta
                .and_then(|m| m.get("tier"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            total_sub_months: root
                .get("cumulative")
                .and_then(|c| c.get("months"))
                .and_then(Value::as_i64)
                .unwrap_or(0),
        }
    }

    /// The user card's sub age line (`UserInfoPopup::updateUserData`), or
    /// `None` when there is nothing to show.
    pub fn label(&self) -> Option<String> {
        if self.is_sub_hidden {
            Some("Subscription status hidden".to_owned())
        } else if self.is_subbed {
            Some(format!(
                "★ Tier {} - Subscribed for {} months",
                self.sub_tier, self.total_sub_months
            ))
        } else if self.total_sub_months != 0 {
            Some(format!(
                "★ Previously subscribed for {} months",
                self.total_sub_months
            ))
        } else {
            None
        }
    }
}

/// `IvrApi::getSubage`: `GET twitch/subage/{user}/{channel}`.
pub async fn get_subage(
    client: &reqwest::Client,
    user: &str,
    channel: &str,
) -> Result<Subage, FetchError> {
    let url = format!("{BASE_URL}twitch/subage/{user}/{channel}");
    let text = get_text(client, &url, |r| r).await?;
    Ok(Subage::from_json(&serde_json::from_str(&text)?))
}

/// A user in IVR's mod, VIP and founder lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IvrUser {
    pub id: String,
    pub login: String,
    pub display_name: String,
}

impl IvrUser {
    fn list(value: Option<&Value>) -> Vec<Self> {
        let Some(items) = value.and_then(Value::as_array) else {
            return Vec::new();
        };
        items
            .iter()
            .map(|item| {
                let field = |name: &str| {
                    item.get(name)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                Self {
                    id: field("id"),
                    login: field("login"),
                    display_name: field("displayName"),
                }
            })
            .collect()
    }
}

/// `IvrModVip`: a channel's mods and VIPs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModVip {
    pub mods: Vec<IvrUser>,
    pub vips: Vec<IvrUser>,
}

impl ModVip {
    pub fn from_json(root: &Value) -> Self {
        Self {
            mods: IvrUser::list(root.get("mods")),
            vips: IvrUser::list(root.get("vips")),
        }
    }
}

/// `IvrResolve`: the roles the user card shows (Technorino).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserRoles {
    pub is_partner: bool,
    pub is_affiliate: bool,
    pub is_bot: bool,
    pub is_staff: bool,
    /// `roles.isStaff` is `false` rather than `null`.
    pub is_ex_staff: bool,
    /// The profile banner's URL (Moltorino's usercard banner), if any.
    pub banner: Option<String>,
}

impl UserRoles {
    /// From the array `twitch/user?login=` answers; its first user.
    pub fn from_json(root: &Value) -> Self {
        let Some(user) = root.get(0) else {
            return Self::default();
        };
        let roles = user.get("roles");
        let role = |name: &str| roles.and_then(|r| r.get(name));
        let flag = |name: &str| role(name).and_then(Value::as_bool).unwrap_or(false);
        Self {
            is_partner: flag("isPartner"),
            is_affiliate: flag("isAffiliate"),
            is_bot: user
                .get("verifiedBot")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_staff: flag("isStaff"),
            is_ex_staff: role("isStaff") == Some(&Value::Bool(false)),
            banner: user
                .get("banner")
                .and_then(Value::as_str)
                .filter(|b| b.starts_with("https://"))
                .map(str::to_owned),
        }
    }

    /// The user card's roles line (`UserInfoPopup::updateUserData`), e.g.
    /// `"Partner Staff "`.
    pub fn label(&self) -> String {
        [
            (self.is_bot, "Bot "),
            (self.is_partner, "Partner "),
            (self.is_affiliate, "Affiliate "),
            (self.is_staff, "Staff "),
            (self.is_ex_staff, "Ex-Staff "),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, text)| text)
        .collect()
    }
}

async fn get_json(client: &reqwest::Client, path: &str) -> Result<Value, FetchError> {
    get_url_json(client, &format!("{BASE_URL}{path}")).await
}

async fn get_url_json(client: &reqwest::Client, url: &str) -> Result<Value, FetchError> {
    let text = get_text(client, url, |r| {
        r.timeout(std::time::Duration::from_secs(5))
            .header("Accept", "application/json")
    })
    .await?;
    Ok(serde_json::from_str(&text)?)
}

/// `IvrApi::getModVip`: `GET twitch/modvip/{channel}`.
pub async fn get_mod_vip(client: &reqwest::Client, channel: &str) -> Result<ModVip, FetchError> {
    let root = get_json(client, &format!("twitch/modvip/{channel}")).await?;
    Ok(ModVip::from_json(&root))
}

/// `IvrApi::getFounders`: `GET twitch/founders/{channel}`.
pub async fn get_founders(
    client: &reqwest::Client,
    channel: &str,
) -> Result<Vec<IvrUser>, FetchError> {
    let root = get_json(client, &format!("twitch/founders/{channel}")).await?;
    Ok(IvrUser::list(root.get("founders")))
}

/// `IvrApi::getUserRoles`: `GET twitch/user?login={user}`.
pub async fn get_user_roles(client: &reqwest::Client, user: &str) -> Result<UserRoles, FetchError> {
    let url = reqwest::Url::parse_with_params(&format!("{BASE_URL}twitch/user"), [("login", user)])
        .map_err(|_| FetchError::NotFound)?;
    let root = get_url_json(client, url.as_str()).await?;
    Ok(UserRoles::from_json(&root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_mods_vips_and_founders() {
        let modvip = ModVip::from_json(&json!({
            "mods": [{"id": "1", "login": "a", "displayName": "A", "grantedAt": "x"}],
            "vips": []
        }));
        assert_eq!(
            modvip.mods,
            [IvrUser {
                id: "1".into(),
                login: "a".into(),
                display_name: "A".into()
            }]
        );
        assert!(modvip.vips.is_empty());
        assert!(IvrUser::list(json!({}).get("founders")).is_empty());
    }

    #[test]
    fn labels_roles() {
        let roles = UserRoles::from_json(&json!([{
            "verifiedBot": false,
            "roles": {"isAffiliate": false, "isPartner": true, "isStaff": false}
        }]));
        assert_eq!(roles.label(), "Partner Ex-Staff ");
        let staff = UserRoles::from_json(&json!([{
            "verifiedBot": true,
            "roles": {"isAffiliate": true, "isPartner": false, "isStaff": true}
        }]));
        assert_eq!(staff.label(), "Bot Affiliate Staff ");
        assert_eq!(staff.banner, None);
        let banner = UserRoles::from_json(&json!([{
            "banner": "https://static-cdn.jtvnw.net/jtv_user_pictures/b-profile_banner-480.png"
        }]));
        assert_eq!(
            banner.banner.as_deref(),
            Some("https://static-cdn.jtvnw.net/jtv_user_pictures/b-profile_banner-480.png")
        );
        let plain = UserRoles::from_json(&json!([{"roles": {"isStaff": null}}]));
        assert_eq!(plain.label(), "");
        assert_eq!(UserRoles::from_json(&json!([])).label(), "");
    }

    #[test]
    fn labels_sub_ages() {
        let subbed = Subage::from_json(&json!({
            "statusHidden": false,
            "meta": {"tier": "1"},
            "cumulative": {"months": 14}
        }));
        assert_eq!(
            subbed.label().as_deref(),
            Some("★ Tier 1 - Subscribed for 14 months")
        );
        let past = Subage::from_json(&json!({"meta": null, "cumulative": {"months": 3}}));
        assert_eq!(
            past.label().as_deref(),
            Some("★ Previously subscribed for 3 months")
        );
        let hidden = Subage::from_json(&json!({"statusHidden": true, "meta": null}));
        assert_eq!(
            hidden.label().as_deref(),
            Some("Subscription status hidden")
        );
        let never = Subage::from_json(&json!({"meta": null, "cumulative": {"months": 0}}));
        assert_eq!(never.label(), None);
    }
}
