//! Watches a real Kick chat for a while and reports how it went:
//!
//! ```sh
//! cargo run -p chatterino-kick --example probe -- xqc 60
//! ```
//!
//! It prints counts and shapes, not what people wrote.

use std::collections::BTreeMap;
use std::time::Duration;

use chatterino_kick::{Event, Feed, FeedUpdate, Site, slug};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_else(|| "xqc".to_owned());
    let secs = args.next().and_then(|s| s.parse().ok()).unwrap_or(30);
    let slug = slug::parse(&name).expect("not a channel name");
    let site = Site::new(chatterino_providers::http_client());

    let channel = match site.channel(&slug).await {
        Ok(channel) => channel,
        Err(err) => {
            println!("lookup: FAILED: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "lookup: ok, {} (user {}, channel {}, chatroom {}), live: {}, {} subscriber badges",
        channel.slug,
        channel.user_id,
        channel.channel_id,
        channel.chatroom_id,
        channel.livestream.is_some(),
        channel.subscriber_badges.len(),
    );
    match site.history(channel.channel_id).await {
        Ok(history) => println!("history: ok, {} messages", history.messages.len()),
        Err(err) => println!("history: FAILED: {err}"),
    }
    match site.emotes(&slug).await {
        Ok(sets) => {
            let sizes: Vec<_> = sets.iter().map(|s| (&s.name, s.emotes.len())).collect();
            println!("emotes: ok, {sizes:?}");
        }
        Err(err) => println!("emotes: FAILED: {err}"),
    }

    match site.member(&slug, &slug).await {
        Ok(member) => println!("member: ok, {member:?}"),
        Err(err) => println!("member: FAILED: {err}"),
    }

    let (feed, mut updates) = Feed::start(site);
    feed.join(channel.room());
    let mut counts = BTreeMap::<String, u32>::new();
    let watch = async {
        while let Some(update) = updates.recv().await {
            let kind = match update {
                FeedUpdate::Joined(_) => {
                    println!("feed: joined");
                    continue;
                }
                FeedUpdate::Lost(_, why) => {
                    println!("feed: LOST: {why}");
                    continue;
                }
                FeedUpdate::Event(_, Event::Message(m)) if m.reply.is_some() => "Reply".to_owned(),
                FeedUpdate::Event(_, event) => {
                    let debug = format!("{event:?}");
                    let end = debug.find(|c: char| !c.is_alphanumeric());
                    debug[..end.unwrap_or(debug.len())].to_owned()
                }
            };
            *counts.entry(kind).or_default() += 1;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(secs), watch).await;
    println!("after {secs} s: {counts:?}");
}
