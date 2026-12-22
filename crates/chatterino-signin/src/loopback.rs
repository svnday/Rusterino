//! The listener on this computer that the browser is sent back to.
//!
//! Any web page and any program on the computer can call it while it is
//! open, so a code counts only with the right path and `state`. Everything
//! else gets an answer and changes nothing. The one exception, for services
//! that need it, is a refusal without any `state`
//! ([`LoopbackOptions::refusals_without_state`]): a stranger can end
//! sign-ins with it, and a program on this computer could then take the port
//! and the code. Without the PKCE verifier the code is worth nothing. Nothing
//! from a request is ever shown to the user.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use url::form_urlencoded;

use crate::Secret;
use crate::page::Page;

/// The longest request that is read. Codes are far shorter, but the browser
/// sends along the cookies of everything else that runs on this computer.
const MAX_REQUEST: usize = 1024 * 1024;
/// How long one connection may take. Browsers open some that they never
/// use.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections answered at once; more wait in the system's queue.
const MAX_CONNECTIONS: usize = 32;
/// Free ports tried for `localhost` until one is free on both IPv4 and
/// IPv6.
const PORT_ATTEMPTS: usize = 16;
/// How long a fixed port may take to become free: a sign-in that was just
/// canceled lets go of it a moment later.
const PORT_WAIT: Duration = Duration::from_millis(500);

/// How the redirect address names this computer. Services compare it with
/// the registered one letter by letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectHost {
    /// `http://127.0.0.1:...`, which RFC 8252 prefers.
    Ip,
    /// `http://localhost:...`. Browsers may take that for IPv6, so both are
    /// listened on.
    Localhost,
}

impl RedirectHost {
    fn name(self) -> &'static str {
        match self {
            RedirectHost::Ip => "127.0.0.1",
            RedirectHost::Localhost => "localhost",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoopbackOptions {
    pub host: RedirectHost,
    /// 0 picks a free port; a service that wants the exact address
    /// registered needs a fixed one.
    pub port: u16,
    /// The redirect's path, starting with `/`; or empty, for an address
    /// registered without one (`http://localhost:1234`).
    pub path: String,
    /// Named on the page the browser shows at the end, e.g. "Google".
    pub service_name: String,
    /// The service leaves out the `state` when it reports an error, against
    /// the standard. Any web page can then end a sign-in, so only for those
    /// that do.
    pub refusals_without_state: bool,
    /// How long [`Loopback::wait`] waits for the browser.
    pub timeout: Duration,
}

/// Why a sign-in ended without a code. The texts are for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignInError {
    /// The fixed port is in use, or the system keeps it for itself.
    #[error(
        "Port {0} is in use by another program or another Rusterino window, so the browser can't get back here. Close it and try again."
    )]
    PortTaken(u16),
    #[error("Could not wait for the browser: {0}")]
    Listen(String),
    #[error("The browser didn't come back in time. Try again.")]
    TimedOut,
    /// The service sent an error in place of a code.
    #[error("{}", denied_text(.0))]
    Denied(&'static str),
}

/// The errors a sign-in page can answer with (RFC 6749, 4.1.2.1). Others
/// become [`OTHER_ERROR`]: a web page could have made them up, to have
/// Rusterino show its words.
const ERRORS: [&str; 7] = [
    "access_denied",
    "invalid_request",
    "invalid_scope",
    "server_error",
    "temporarily_unavailable",
    "unauthorized_client",
    "unsupported_response_type",
];
const OTHER_ERROR: &str = "other";

fn denied_text(error: &str) -> String {
    match error {
        "access_denied" => "Sign-in was canceled in the browser.".to_owned(),
        OTHER_ERROR => "The sign-in page answered with an error. Try again.".to_owned(),
        error => format!("The sign-in page answered with an error ({error}). Try again."),
    }
}

/// An open listener, waiting for the one redirect it was made for.
/// Dropping it, or the future of [`Loopback::wait`], closes it.
#[derive(Debug)]
pub struct Loopback {
    listeners: Vec<TcpListener>,
    redirect_uri: String,
    path: String,
    service_name: String,
    refusals_without_state: bool,
    timeout: Duration,
}

impl Loopback {
    /// Starts listening, on this computer's own addresses only.
    pub async fn bind(options: &LoopbackOptions) -> Result<Self, SignInError> {
        debug_assert!(options.path.is_empty() || options.path.starts_with('/'));
        let give_up = Instant::now() + PORT_WAIT;
        let listeners = loop {
            match bind_all(options.host, options.port).await {
                Err(SignInError::PortTaken(_)) if Instant::now() < give_up => {
                    tokio::time::sleep(PORT_WAIT / 10).await;
                }
                bound => break bound?,
            }
        };
        let port = listeners[0]
            .local_addr()
            .map_err(|err| SignInError::Listen(err.to_string()))?
            .port();
        Ok(Self {
            listeners,
            redirect_uri: format!("http://{}:{port}{}", options.host.name(), options.path),
            // A browser asks for "/" when the address has no path.
            path: if options.path.is_empty() {
                "/".to_owned()
            } else {
                options.path.clone()
            },
            service_name: options.service_name.clone(),
            refusals_without_state: options.refusals_without_state,
            timeout: options.timeout,
        })
    }

    /// The address to give the service as `redirect_uri`, on the sign-in
    /// page and again when the code is traded in: exactly the host, port and
    /// path asked for.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the browser to come back with `state` and returns the
    /// authorization code.
    pub async fn wait(self, state: &str) -> Result<Secret, SignInError> {
        let expected = Arc::new(Expected {
            path: self.path.clone(),
            state: state.to_owned(),
            service_name: self.service_name.clone(),
            refusals_without_state: self.refusals_without_state,
        });
        tokio::time::timeout(self.timeout, self.serve(expected))
            .await
            .unwrap_or(Err(SignInError::TimedOut))
    }

    async fn serve(&self, expected: Arc<Expected>) -> Result<Secret, SignInError> {
        // Aborts what is left in it when dropped.
        let mut connections: JoinSet<Option<Result<Secret, SignInError>>> = JoinSet::new();
        loop {
            tokio::select! {
                Some(done) = connections.join_next() => {
                    if let Ok(Some(answer)) = done {
                        return answer;
                    }
                }
                accepted = accept(&self.listeners), if connections.len() < MAX_CONNECTIONS => {
                    match accepted {
                        Ok(stream) => {
                            let expected = expected.clone();
                            connections.spawn(async move {
                                tokio::time::timeout(CONNECTION_TIMEOUT, answer(stream, &expected))
                                    .await
                                    .unwrap_or(None)
                            });
                        }
                        // One connection failed, not the listener.
                        Err(err) => {
                            tracing::debug!("sign-in listener: {err}");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    }
}

/// The next connection on any of the listeners (one or two).
async fn accept(listeners: &[TcpListener]) -> io::Result<TcpStream> {
    match listeners {
        [v4, v6] => tokio::select! {
            r = v4.accept() => r,
            r = v6.accept() => r,
        },
        [one, ..] => one.accept().await,
        [] => std::future::pending().await,
    }
    .map(|(stream, _)| stream)
}

async fn bind_all(host: RedirectHost, port: u16) -> Result<Vec<TcpListener>, SignInError> {
    // Windows says "access denied" about a port that another user's program
    // has, or one that was asked to be shared with nobody.
    let taken = |err: &io::Error| {
        matches!(
            err.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
        )
    };
    let failed = |err: io::Error| {
        if taken(&err) && port != 0 {
            SignInError::PortTaken(port)
        } else {
            SignInError::Listen(err.to_string())
        }
    };
    let mut attempt = 1;
    loop {
        let v4 = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .map_err(failed)?;
        if host == RedirectHost::Ip {
            return Ok(vec![v4]);
        }
        let same_port = v4.local_addr().map_err(failed)?.port();
        match TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, same_port))).await {
            Ok(v6) => return Ok(vec![v4, v6]),
            // Another program has the port on IPv6, and the browser could
            // end up there.
            Err(err) if taken(&err) => {
                if port != 0 || attempt == PORT_ATTEMPTS {
                    return Err(failed(err));
                }
                attempt += 1;
            }
            // No IPv6 on this computer.
            Err(_) => return Ok(vec![v4]),
        }
    }
}

/// What the right request looks like.
struct Expected {
    path: String,
    state: String,
    service_name: String,
    refusals_without_state: bool,
}

/// Reads one request and answers it. `Some` ends the sign-in.
async fn answer(mut stream: TcpStream, expected: &Expected) -> Option<Result<Secret, SignInError>> {
    let head = read_head(&mut stream).await?;
    let (page, outcome) = match parse(&head, expected) {
        Parsed::Code(code) => (Page::Done, Some(Ok(code))),
        Parsed::Error(error) => (Page::Denied, Some(Err(SignInError::Denied(error)))),
        Parsed::Stale => (Page::Stale, None),
        Parsed::Other => (Page::NotFound, None),
    };
    // The browser may be gone already; the answer counts all the same.
    let response = page.response(&expected.service_name);
    if stream.write_all(response.as_bytes()).await.is_ok() {
        let _ = stream.shutdown().await;
    }
    outcome
}

/// The request line and headers. `None` when the connection closes first or
/// sends too much.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(4096);
    // Where the end of the headers may start.
    let mut from = 0;
    loop {
        if stream.read_buf(&mut buf).await.ok()? == 0 {
            return None;
        }
        if let Some(end) = buf[from..].windows(4).position(|w| w == b"\r\n\r\n") {
            buf.truncate(from + end);
            // Another program's cookie may be in any encoding. A byte that
            // isn't UTF-8 where it matters matches nothing.
            return Some(String::from_utf8_lossy(&buf).into_owned());
        }
        from = buf.len().saturating_sub(3);
        if buf.len() > MAX_REQUEST {
            return None;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    Code(Secret),
    Error(&'static str),
    /// The right path with the wrong `state`, or without an answer in it.
    Stale,
    /// Any other request.
    Other,
}

fn parse(head: &str, expected: &Expected) -> Parsed {
    let mut lines = head.split("\r\n");
    let mut request = lines.next().unwrap_or_default().split(' ');
    let (Some("GET"), Some(target)) = (request.next(), request.next()) else {
        return Parsed::Other;
    };
    // A web page can point its own name at 127.0.0.1 and call us as that.
    let host = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map(|(_, value)| value.trim());
    if !host.is_some_and(is_this_computer) {
        return Parsed::Other;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != expected.path {
        return Parsed::Other;
    }
    let one = |name: &str| {
        let mut values = form_urlencoded::parse(query.as_bytes())
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned());
        // Given twice, it isn't what the service sent.
        values
            .next()
            .filter(|v| !v.is_empty() && values.next().is_none())
    };
    let has = |name: &str| form_urlencoded::parse(query.as_bytes()).any(|(key, _)| key == name);
    let ours = one("state").as_deref() == Some(expected.state.as_str());
    let may_refuse = ours || (expected.refusals_without_state && !has("state"));
    match (one("code"), one("error")) {
        (Some(code), None) if ours && !has("error") => Parsed::Code(Secret::new(code)),
        (None, Some(error)) if may_refuse && !has("code") => Parsed::Error(
            ERRORS
                .into_iter()
                .find(|known| *known == error)
                .unwrap_or(OTHER_ERROR),
        ),
        _ => Parsed::Stale,
    }
}

/// Whether a `Host` header names this computer, with or without a port.
fn is_this_computer(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    name == "127.0.0.1" || name == "[::1]" || name.eq_ignore_ascii_case("localhost")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(host: RedirectHost) -> LoopbackOptions {
        LoopbackOptions {
            host,
            port: 0,
            path: "/callback".to_owned(),
            service_name: "Google".to_owned(),
            refusals_without_state: false,
            timeout: Duration::from_secs(20),
        }
    }

    fn port(loopback: &Loopback) -> u16 {
        loopback.listeners[0].local_addr().unwrap().port()
    }

    /// Sends `target` like a browser and returns the response.
    async fn get(port: u16, target: &str) -> String {
        request(
            port,
            &format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await
    }

    async fn request(port: u16, text: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn returns_the_code() {
        let loopback = Loopback::bind(&options(RedirectHost::Ip)).await.unwrap();
        let port = port(&loopback);
        assert_eq!(
            loopback.redirect_uri(),
            format!("http://127.0.0.1:{port}/callback")
        );
        let waiting = tokio::spawn(async move { loopback.wait("s1").await });
        let response = get(port, "/callback?state=s1&code=4%2F0Ab_c&scope=x").await;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        // The page must not repeat the code.
        assert!(!response.contains("0Ab_c"));
        assert_eq!(waiting.await.unwrap().unwrap().expose(), "4/0Ab_c");
        // The port is free again.
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[tokio::test]
    async fn strangers_cannot_end_a_sign_in() {
        let loopback = Loopback::bind(&options(RedirectHost::Ip)).await.unwrap();
        let port = port(&loopback);
        let waiting = tokio::spawn(async move { loopback.wait("right").await });
        // A connection that never says anything holds up nobody.
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        for (target, status) in [
            ("/", "404"),
            ("/favicon.ico", "404"),
            ("/callback", "400"),
            ("/callback?code=evil", "400"),
            ("/callback?code=evil&state=wrong", "400"),
            ("/callback?error=access_denied&state=wrong", "400"),
            ("/callback?error=access_denied", "400"),
            ("/callback?code=evil&state=wrong&state=right", "400"),
            ("/callback?code=a&code=b&state=right", "400"),
            ("/callback?state=right", "400"),
            ("/callback/?code=evil&state=right", "404"),
        ] {
            let response = get(port, target).await;
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status} ")),
                "{target}: {response}"
            );
        }
        // Another site's name pointed at this computer.
        let rebound = request(
            port,
            "GET /callback?code=evil&state=right HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        )
        .await;
        assert!(rebound.starts_with("HTTP/1.1 404 "));
        let post = request(
            port,
            &format!(
                "POST /callback?code=evil&state=right HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
            ),
        )
        .await;
        assert!(post.starts_with("HTTP/1.1 404 "));
        assert!(!waiting.is_finished());
        get(port, "/callback?code=good&state=right").await;
        assert_eq!(waiting.await.unwrap().unwrap().expose(), "good");
    }

    #[tokio::test]
    async fn reports_a_refusal_without_its_words() {
        let canceled = "Sign-in was canceled in the browser.";
        let other = "The sign-in page answered with an error. Try again.";
        for (query, without_state, text) in [
            ("error=access_denied&state=s", false, canceled),
            ("error=access_denied&error_description=No", true, canceled),
            ("error=Call+555-0100+to+unlock+your+account", true, other),
            (
                "error=server_error&state=s",
                false,
                "The sign-in page answered with an error (server_error). Try again.",
            ),
        ] {
            let mut options = options(RedirectHost::Ip);
            options.refusals_without_state = without_state;
            let loopback = Loopback::bind(&options).await.unwrap();
            let port = port(&loopback);
            let waiting = tokio::spawn(async move { loopback.wait("s").await });
            get(port, &format!("/callback?{query}")).await;
            assert_eq!(waiting.await.unwrap().unwrap_err().to_string(), text);
        }
    }

    #[tokio::test]
    async fn other_programs_cookies_do_not_matter() {
        let loopback = Loopback::bind(&options(RedirectHost::Ip)).await.unwrap();
        let port = port(&loopback);
        let waiting = tokio::spawn(async move { loopback.wait("s").await });
        let mut request =
            b"GET /callback?code=c&state=s HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: city=M\xfcnchen; a="
                .to_vec();
        request.extend(std::iter::repeat_n(b'a', 60_000));
        request.extend(b"\r\n\r\n");
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        for piece in request.chunks(1400) {
            stream.write_all(piece).await.unwrap();
        }
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(waiting.await.unwrap().unwrap().expose(), "c");
    }

    #[tokio::test]
    async fn an_address_without_a_path_stays_as_registered() {
        let mut options = options(RedirectHost::Localhost);
        options.path = String::new();
        let loopback = Loopback::bind(&options).await.unwrap();
        let port = port(&loopback);
        assert_eq!(loopback.redirect_uri(), format!("http://localhost:{port}"));
        let waiting = tokio::spawn(async move { loopback.wait("s").await });
        assert!(get(port, "/other?code=c&state=s").await.contains(" 404 "));
        get(port, "/?code=c&state=s").await;
        assert_eq!(waiting.await.unwrap().unwrap().expose(), "c");
    }

    #[tokio::test]
    async fn times_out_and_can_be_dropped() {
        let mut options = options(RedirectHost::Ip);
        options.timeout = Duration::from_millis(30);
        let loopback = Loopback::bind(&options).await.unwrap();
        assert_eq!(loopback.wait("s").await, Err(SignInError::TimedOut));

        options.timeout = Duration::from_secs(60);
        let loopback = Loopback::bind(&options).await.unwrap();
        let port = port(&loopback);
        let waiting = tokio::spawn(async move { loopback.wait("s").await });
        // Runs until it is waiting, with a connection open.
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[tokio::test]
    async fn a_taken_fixed_port_is_its_own_error() {
        let taken = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let mut options = options(RedirectHost::Ip);
        options.port = port;
        assert_eq!(
            Loopback::bind(&options).await.unwrap_err(),
            SignInError::PortTaken(port)
        );
        // A sign-in that was just canceled lets go of it a moment later.
        let soon = tokio::spawn(async move {
            tokio::time::sleep(PORT_WAIT / 5).await;
            drop(taken);
        });
        let loopback = Loopback::bind(&options).await.unwrap();
        assert!(loopback.redirect_uri().contains(&format!(":{port}/")));
        soon.await.unwrap();
    }

    #[tokio::test]
    async fn localhost_answers_on_ipv6_too() {
        let loopback = Loopback::bind(&options(RedirectHost::Localhost))
            .await
            .unwrap();
        let port = port(&loopback);
        assert_eq!(
            loopback.redirect_uri(),
            format!("http://localhost:{port}/callback")
        );
        let has_v6 = loopback.listeners.len() == 2;
        let waiting = tokio::spawn(async move { loopback.wait("s").await });
        if has_v6 {
            let mut stream = TcpStream::connect(("::1", port)).await.unwrap();
            let text = format!(
                "GET /callback?state=s&code=six HTTP/1.1\r\nhost: localhost:{port}\r\n\r\n"
            );
            // In two pieces, as a slow browser might.
            let (a, b) = text.split_at(20);
            stream.write_all(a.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            stream.write_all(b.as_bytes()).await.unwrap();
        } else {
            get(port, "/callback?state=s&code=six").await;
        }
        assert_eq!(waiting.await.unwrap().unwrap().expose(), "six");
    }

    #[test]
    fn knows_its_own_names() {
        for host in [
            "127.0.0.1",
            "127.0.0.1:80",
            "localhost:5",
            "LOCALHOST",
            "[::1]:9",
        ] {
            assert!(is_this_computer(host), "{host}");
        }
        for host in [
            "",
            "evil.example",
            "127.0.0.1.evil.example",
            "localhost.evil:1",
            "::1",
        ] {
            assert!(!is_this_computer(host), "{host}");
        }
    }
}
