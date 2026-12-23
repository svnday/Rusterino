//! Polls and predictions: `/poll`, `/endpoll`, `/cancelpoll`,
//! `/prediction`, `/lockprediction`, `/cancelprediction` and
//! `/completeprediction`.
//!
//! Ported from `controllers/commands/builtin/twitch/Poll.cpp`,
//! `Prediction.cpp` and `parseUserParticipationAction` in
//! `controllers/commands/common/ChannelAction.cpp`.

use chatterino_core::channel_action::parse_duration_to_seconds;
use chatterino_core::command_line::{self, AfterPositional};
use chatterino_core::split_header::localize_number;
use chatterino_helix::{Poll, Prediction};

use super::CommandContext;
use super::CommandHost;
use super::moderation::twitch_room_id_named;

const POLL_USAGE: &str = r#"Usage: "/poll --title "<title>" --duration <duration>[time unit] --choice "<choice1>" --choice "<choice2>" [options...]" - Creates a poll for users to vote among the defined options. Title may not exceed 60 characters. There must be between two and five poll choices. Duration must be a positive integer; time unit (optional, default=s) must be one of s, m; maximum duration is 30 minutes. Options: --points <points> to allow spending the specified channel points for each additional vote."#;

const PREDICTION_USAGE: &str = r#"Usage: "/prediction --title "<title>" --choice "<choice1>" --choice "<choice2>" --duration <duration>[time unit]" - Creates a prediction for users to guess among the defined options. Title may not exceed 45 characters. There must be between two and ten choices. Duration must be a positive integer; time unit (optional, default=s) must be one of s, m; maximum duration is 30 minutes."#;

const COMPLETE_USAGE: &str = r#"Usage: /completeprediction --choice "<choice>" or /completeprediction --index <index> - Selects a winner for an outstanding prediction. The choice can be written in any case, and its beginning is enough if only one outcome starts with it. Alternatively, you may specify the one-based index of the winning outcome."#;

/// `StartUserParticipationAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParticipationAction {
    pub title: String,
    pub choices: Vec<String>,
    pub duration_secs: i64,
    pub points_per_vote: i64,
}

/// `parseUserParticipationAction` after the channel check: the words are
/// joined and split like a shell command, so quoted titles and choices
/// keep their spaces.
pub fn parse_participation(
    words: &[String],
    usage: &str,
    min_secs: i64,
    max_secs: i64,
) -> Result<ParticipationAction, String> {
    const TITLE: usize = 0;
    const DURATION: usize = 1;
    const CHOICE: usize = 2;
    const POINTS: usize = 3;
    let args = command_line::split_command(&words.join(" "));
    let parsed = command_line::parse(
        &args,
        &[
            &["t", "title"],
            &["d", "duration"],
            &["c", "choice"],
            &["p", "points"],
        ],
        AfterPositional::ParseAsOptions,
    );
    if !parsed.is_set(TITLE) {
        return Err(format!("Missing title - {usage}"));
    }
    if !parsed.is_set(DURATION) {
        return Err(format!("Missing duration - {usage}"));
    }
    let duration = parse_duration_to_seconds(parsed.value(DURATION), 1);
    if duration <= 0 {
        return Err(format!("Invalid duration - {usage}"));
    }
    if !parsed.is_set(CHOICE) {
        return Err(format!("Missing choices - {usage}"));
    }
    let mut action = ParticipationAction {
        title: parsed.value(TITLE).to_owned(),
        choices: parsed.values(CHOICE).to_vec(),
        duration_secs: duration.clamp(min_secs, max_secs),
        points_per_vote: 0,
    };
    if parsed.is_set(POINTS) {
        // `toInt`: 32 bits.
        match parsed.value(POINTS).trim().parse::<i32>() {
            Ok(points) => action.points_per_vote = i64::from(points),
            Err(_) => return Err(format!("Invalid points - {usage}")),
        }
    }
    Ok(action)
}

/// The shared start of the commands: a Twitch channel (the message has
/// no period), then parsing, then logged in.
fn start(
    app: &mut dyn CommandHost,
    ctx: &CommandContext,
    command: &str,
    anonymous: &str,
) -> Option<String> {
    let room_id = twitch_room_id_named(
        app,
        ctx,
        &format!("The {command} command only works in Twitch channels"),
    )?;
    if app.session().account.is_none() {
        app.add_system_message(&ctx.channel, anonymous);
        return None;
    }
    Some(room_id)
}

// ---------------------------------------------------------------- polls

pub fn create_poll(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) =
        twitch_room_id_named(app, ctx, "The /poll command only works in Twitch channels")
    else {
        return String::new();
    };
    let poll = match parse_participation(&ctx.words, POLL_USAGE, 10, 1800) {
        Ok(poll) => poll,
        Err(error) => {
            app.add_system_message(&ctx.channel, &error);
            return String::new();
        }
    };
    if app.session().account.is_none() {
        app.add_system_message(&ctx.channel, "You must be logged in to create a poll!");
        return String::new();
    }
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(
                match helix
                    .create_poll(
                        &room_id,
                        &poll.title,
                        &poll.choices,
                        poll.duration_secs,
                        poll.points_per_vote,
                    )
                    .await
                {
                    Ok(()) => format!("Created poll: '{}'", poll.title),
                    Err(e) => format!("Failed to create poll - {}", e.message),
                },
            )
        });
    String::new()
}

/// The `/endpoll` result line: the winner, a draw or no votes.
pub fn poll_ended_text(poll: &Poll) -> String {
    let Some(first) = poll.choices.first() else {
        return format!("Poll ended with zero votes: '{}'", poll.title);
    };
    let mut winner = first;
    let mut total = 0;
    let mut winners = 0;
    for choice in &poll.choices {
        total += choice.votes;
        if choice.votes > winner.votes {
            winner = choice;
            winners = 1;
        } else if choice.votes == winner.votes {
            winners += 1;
        }
    }
    if total == 0 {
        return format!("Poll ended with zero votes: '{}'", poll.title);
    }
    if winners > 1 {
        return format!("Poll ended in a draw: '{}'", poll.title);
    }
    #[allow(clippy::cast_precision_loss)] // vote counts are small
    let percent = 100.0 * winner.votes as f64 / total.max(1) as f64;
    format!(
        "Ended poll: '{}' - '{}' won with {} votes ({percent:.1}%)",
        poll.title, winner.title, winner.votes
    )
}

/// `/endpoll` and `/cancelpoll`: find the latest poll, then end it.
fn end_poll(app: &mut dyn CommandHost, ctx: &CommandContext, cancel: bool) -> String {
    let (command, anonymous) = if cancel {
        ("/cancelpoll", "You must be logged in to cancel a poll!")
    } else {
        ("/endpoll", "You must be logged in to end a poll!")
    };
    let Some(room_id) = start(app, ctx, command, anonymous) else {
        return String::new();
    };
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let polls = match helix.get_polls(&room_id, 1).await {
                Ok(polls) => polls,
                Err(e) => return Some(format!("Failed to query polls - {}", e.message)),
            };
            let Some(poll) = polls.first() else {
                return Some("Failed to find any polls".to_owned());
            };
            if poll.status != "ACTIVE" {
                return Some("Could not find an active poll".to_owned());
            }
            Some(match helix.end_poll(&room_id, &poll.id, cancel).await {
                Ok(data) if cancel => format!("Canceled poll: '{}'", data.title),
                Ok(data) => poll_ended_text(&data),
                Err(e) if cancel => format!("Failed to cancel the poll - {}", e.message),
                Err(e) => format!("Failed to end the poll - {}", e.message),
            })
        });
    String::new()
}

pub fn end_poll_command(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    end_poll(app, ctx, false)
}

pub fn cancel_poll(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    end_poll(app, ctx, true)
}

// ---------------------------------------------------------- predictions

pub fn create_prediction(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id_named(
        app,
        ctx,
        "The /prediction command only works in Twitch channels",
    ) else {
        return String::new();
    };
    let data = match parse_participation(&ctx.words, PREDICTION_USAGE, 30, 1800) {
        Ok(data) => data,
        Err(error) => {
            app.add_system_message(&ctx.channel, &error);
            return String::new();
        }
    };
    if app.session().account.is_none() {
        app.add_system_message(
            &ctx.channel,
            "You must be logged in to create a prediction!",
        );
        return String::new();
    }
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            Some(
                match helix
                    .create_prediction(&room_id, &data.title, &data.choices, data.duration_secs)
                    .await
                {
                    Ok(()) => format!("Created prediction: '{}'", data.title),
                    Err(e) => format!("Failed to create prediction - {}", e.message),
                },
            )
        });
    String::new()
}

/// Points wagered and users over all outcomes.
fn totals(prediction: &Prediction) -> (String, String) {
    let points: i64 = prediction.outcomes.iter().map(|o| o.channel_points).sum();
    let users: i64 = prediction.outcomes.iter().map(|o| o.users).sum();
    (localize(points), localize(users))
}

/// `localizeNumbers`, for counts that may in theory be negative.
fn localize(n: i64) -> String {
    let text = localize_number(n.unsigned_abs());
    if n < 0 { format!("-{text}") } else { text }
}

pub fn lock_prediction(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = start(
        app,
        ctx,
        "/lockprediction",
        "You must be logged in to lock a prediction!",
    ) else {
        return String::new();
    };
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let predictions = match helix.get_predictions(&room_id, 1).await {
                Ok(p) => p,
                Err(e) => return Some(format!("Failed to query predictions - {}", e.message)),
            };
            let Some(prediction) = predictions.first() else {
                return Some("Failed to find any predictions".to_owned());
            };
            if prediction.status == "LOCKED" {
                return Some(format!(
                    "The current prediction is already locked: {}",
                    prediction.title
                ));
            }
            if prediction.status != "ACTIVE" {
                return Some("Could not find an active prediction".to_owned());
            }
            Some(
                match helix
                    .end_prediction(&room_id, &prediction.id, false, "")
                    .await
                {
                    Ok(data) => {
                        let (points, users) = totals(&data);
                        format!(
                            "Locked prediction with {points} points wagered by {users} users: '{}'",
                            data.title
                        )
                    }
                    Err(e) => format!("Failed to lock prediction - {}", e.message),
                },
            )
        });
    String::new()
}

pub fn cancel_prediction(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = start(
        app,
        ctx,
        "/cancelprediction",
        "You must be logged in to cancel a prediction!",
    ) else {
        return String::new();
    };
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let predictions = match helix.get_predictions(&room_id, 1).await {
                Ok(p) => p,
                Err(e) => return Some(format!("Failed to query predictions - {}", e.message)),
            };
            let Some(prediction) = predictions.first() else {
                return Some("Failed to find any predictions".to_owned());
            };
            if prediction.status != "ACTIVE" && prediction.status != "LOCKED" {
                return Some("Could not find an open prediction".to_owned());
            }
            Some(
                match helix
                    .end_prediction(&room_id, &prediction.id, true, "")
                    .await
                {
                    Ok(data) => {
                        let (points, users) = totals(&data);
                        format!(
                            "Refunded {points} points to {users} users for prediction: '{}'",
                            data.title
                        )
                    }
                    Err(e) => format!("Failed to cancel prediction - {}", e.message),
                },
            )
        });
    String::new()
}

/// Which outcome `/completeprediction` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Winner {
    Choice(String),
    /// One-based.
    Index(u64),
}

/// `/completeprediction`'s arguments.
pub fn parse_winner(words: &[String]) -> Result<Winner, String> {
    let args = command_line::split_command(&words.join(" "));
    let parsed = command_line::parse(
        &args,
        &[&["c", "choice"], &["i", "index"]],
        AfterPositional::ParseAsOptions,
    );
    match (parsed.is_set(0), parsed.is_set(1)) {
        (true, true) => Err(format!(
            "You may not specify choice and index simultaneously - {COMPLETE_USAGE}"
        )),
        (false, false) => Err(format!(
            "You must specify either choice or index - {COMPLETE_USAGE}"
        )),
        (true, false) => Ok(Winner::Choice(parsed.value(0).to_owned())),
        (false, true) => match parsed.value(1).trim().parse::<u64>() {
            Ok(index) if index > 0 => Ok(Winner::Index(index)),
            _ => Err(format!("Invalid index - {COMPLETE_USAGE}")),
        },
    }
}

/// The winning outcome's ID, or the message saying why there is none.
pub fn find_winner(prediction: &Prediction, winner: &Winner) -> Result<String, String> {
    let outcomes = &prediction.outcomes;
    match winner {
        Winner::Index(index) => {
            let max = outcomes.len();
            usize::try_from(*index)
                .ok()
                .and_then(|i| outcomes.get(i - 1))
                .map(|o| o.id.clone())
                .ok_or_else(|| {
                    format!("Specified index ({index}) exceeds the number of outcomes ({max})")
                })
        }
        Winner::Choice(name) => {
            // As it's written, else in another case, else the one outcome
            // that starts with it.
            let wanted = name.to_lowercase();
            let only = |fits: &dyn Fn(&str) -> bool| {
                let mut fitting = outcomes.iter().filter(|o| fits(&o.title.to_lowercase()));
                fitting.next().filter(|_| fitting.next().is_none())
            };
            let exact = outcomes.iter().find(|o| &o.title == name);
            exact
                .or_else(|| only(&|title| title == wanted))
                .or_else(|| only(&|title| !wanted.is_empty() && title.starts_with(&wanted)))
                .map(|o| o.id.clone())
                .ok_or_else(|| {
                    let options: Vec<String> =
                        outcomes.iter().map(|o| format!("'{}'", o.title)).collect();
                    format!(
                        "Could not find the desired winner. Options include: {}",
                        options.join(", ")
                    )
                })
        }
    }
}

/// The `/completeprediction` result line.
pub fn completed_text(result: &Prediction) -> String {
    let total: i64 = result.outcomes.iter().map(|o| o.channel_points).sum();
    let winner = result
        .outcomes
        .iter()
        .find(|o| Some(&o.id) == result.winning_outcome_id.as_ref())
        .or_else(|| result.outcomes.first());
    let (title, points, users) = winner.map_or(("", 0, 0), |w| {
        (w.title.as_str(), w.channel_points, w.users)
    });
    format!(
        "Completed prediction: {} - '{title}' won {} points ({} profit) to be distributed among \
{} users",
        result.title,
        localize(total),
        localize(total - points),
        localize(users)
    )
}

pub fn complete_prediction(app: &mut dyn CommandHost, ctx: &CommandContext) -> String {
    let Some(room_id) = twitch_room_id_named(
        app,
        ctx,
        "The /completeprediction command only works in Twitch channels",
    ) else {
        return String::new();
    };
    let winner = match parse_winner(&ctx.words) {
        Ok(winner) => winner,
        Err(error) => {
            app.add_system_message(&ctx.channel, &error);
            return String::new();
        }
    };
    let helix = app.session().helix.clone();
    app.session()
        .services
        .spawn_command(ctx.channel.clone(), async move {
            let predictions = match helix.get_predictions(&room_id, 1).await {
                Ok(p) => p,
                Err(e) => {
                    return Some(format!(
                        "Failed to query predictions to complete - {}",
                        e.message
                    ));
                }
            };
            let Some(prediction) = predictions.first() else {
                return Some("You must start a prediction before you can complete one".to_owned());
            };
            if prediction.status != "ACTIVE" && prediction.status != "LOCKED" {
                return Some("Could not find an open prediction to complete".to_owned());
            }
            let winner_id = match find_winner(prediction, &winner) {
                Ok(id) => id,
                Err(text) => return Some(text),
            };
            Some(
                match helix
                    .end_prediction(&room_id, &prediction.id, false, &winner_id)
                    .await
                {
                    Ok(result) => completed_text(&result),
                    Err(e) => format!("Failed to complete prediction - {}", e.message),
                },
            )
        });
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_helix::{PollChoice, PredictionOutcome};

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn parses_polls_like_cpp() {
        let action = parse_participation(
            &words(r#"/poll --title "Best game?" -d 5m -c "Elden Ring" -c Tetris --points 50"#),
            "U",
            10,
            1800,
        )
        .unwrap();
        assert_eq!(
            action,
            ParticipationAction {
                title: "Best game?".to_owned(),
                choices: vec!["Elden Ring".to_owned(), "Tetris".to_owned()],
                duration_secs: 300,
                points_per_vote: 50,
            }
        );
        let clamped = parse_participation(&words("/poll -t x -d 1 -c a"), "U", 10, 1800).unwrap();
        assert_eq!(clamped.duration_secs, 10);
        assert_eq!(
            parse_participation(&words("/poll -d 30 -c a"), "U", 10, 1800),
            Err("Missing title - U".to_owned())
        );
        assert_eq!(
            parse_participation(&words("/poll -t x -c a"), "U", 10, 1800),
            Err("Missing duration - U".to_owned())
        );
        assert_eq!(
            parse_participation(&words("/poll -t x -d zz -c a"), "U", 10, 1800),
            Err("Invalid duration - U".to_owned())
        );
        assert_eq!(
            parse_participation(&words("/poll -t x -d 30"), "U", 10, 1800),
            Err("Missing choices - U".to_owned())
        );
        assert_eq!(
            parse_participation(&words("/poll -t x -d 30 -c a -p lots"), "U", 10, 1800),
            Err("Invalid points - U".to_owned())
        );
    }

    fn poll(votes: &[i64]) -> Poll {
        Poll {
            title: "T".to_owned(),
            choices: votes
                .iter()
                .enumerate()
                .map(|(i, &votes)| PollChoice {
                    id: i.to_string(),
                    title: format!("C{i}"),
                    votes,
                })
                .collect(),
            ..Poll::default()
        }
    }

    #[test]
    fn poll_results_read_like_cpp() {
        assert_eq!(
            poll_ended_text(&poll(&[0, 0])),
            "Poll ended with zero votes: 'T'"
        );
        assert_eq!(poll_ended_text(&poll(&[2, 2])), "Poll ended in a draw: 'T'");
        assert_eq!(
            poll_ended_text(&poll(&[1, 2])),
            "Ended poll: 'T' - 'C1' won with 2 votes (66.7%)"
        );
    }

    fn prediction() -> Prediction {
        Prediction {
            title: "Win?".to_owned(),
            winning_outcome_id: Some("b".to_owned()),
            outcomes: vec![
                PredictionOutcome {
                    id: "a".to_owned(),
                    title: "Yes".to_owned(),
                    users: 3,
                    channel_points: 1500,
                },
                PredictionOutcome {
                    id: "b".to_owned(),
                    title: "No".to_owned(),
                    users: 1,
                    channel_points: 100,
                },
            ],
            ..Prediction::default()
        }
    }

    #[test]
    fn complete_prediction_finds_winners_like_cpp() {
        assert_eq!(
            parse_winner(&words(r#"/completeprediction --choice "No""#)),
            Ok(Winner::Choice("No".to_owned()))
        );
        assert_eq!(
            parse_winner(&words("/completeprediction -i 2")),
            Ok(Winner::Index(2))
        );
        assert!(
            parse_winner(&words("/completeprediction -i 0"))
                .unwrap_err()
                .starts_with("Invalid index - ")
        );
        assert!(
            parse_winner(&words("/completeprediction -i 1 -c a"))
                .unwrap_err()
                .starts_with("You may not specify choice and index simultaneously - ")
        );
        let p = prediction();
        assert_eq!(find_winner(&p, &Winner::Index(2)), Ok("b".to_owned()));
        assert_eq!(
            find_winner(&p, &Winner::Index(3)),
            Err("Specified index (3) exceeds the number of outcomes (2)".to_owned())
        );
        assert_eq!(
            find_winner(&p, &Winner::Choice("Maybe".to_owned())),
            Err("Could not find the desired winner. Options include: 'Yes', 'No'".to_owned())
        );
        let choose = |p: &Prediction, name: &str| find_winner(p, &Winner::Choice(name.to_owned()));
        assert_eq!(choose(&p, "yes"), Ok("a".to_owned()));
        assert_eq!(choose(&p, "n"), Ok("b".to_owned()));
        assert!(choose(&p, "").is_err());
        let mut close = prediction();
        close.outcomes[1].title = "Yesterday".to_owned();
        assert_eq!(choose(&close, "yes"), Ok("a".to_owned()));
        assert!(choose(&close, "ye").is_err(), "it could be either");
        let mut dup = prediction();
        dup.outcomes[1].title = "Yes".to_owned();
        assert_eq!(
            find_winner(&dup, &Winner::Choice("Yes".to_owned())),
            Ok("a".to_owned()),
            "the first outcome with a matching title wins"
        );
        assert_eq!(
            completed_text(&p),
            "Completed prediction: Win? - 'No' won 1,600 points (1,500 profit) to be distributed among 1 users"
        );
    }
}
