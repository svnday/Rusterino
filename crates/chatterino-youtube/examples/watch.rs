//! Prints a YouTube chat to the terminal:
//!
//! ```text
//! cargo run -p chatterino-youtube --example watch -- @handle
//! ```

use chatterino_youtube::{Action, Chat, Client, Event, Source};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let Some(source) = std::env::args().nth(1).and_then(|arg| Source::parse(&arg)) else {
        eprintln!("usage: watch <@handle, channel link or stream link>");
        std::process::exit(2);
    };
    let client = Client::new(chatterino_providers::http_client());
    println!("{source}: {:?}", client.look_up(&source).await);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let _chat = Chat::start(
        &tokio::runtime::Handle::current(),
        client,
        source,
        move |event| {
            let _ = tx.send(event);
        },
    );
    while let Some(event) = rx.recv().await {
        match event {
            Event::Chat { actions, history } => {
                for action in actions {
                    match action {
                        Action::Add(m) => println!(
                            "{}{}: {} {:?}",
                            if history { "(old) " } else { "" },
                            m.author.name,
                            m.text(),
                            m.kind
                        ),
                        other => println!("{other:?}"),
                    }
                }
            }
            other => println!("{other:?}"),
        }
    }
}
