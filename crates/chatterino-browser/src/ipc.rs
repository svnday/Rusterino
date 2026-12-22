//! How the native messaging host (a second copy of the app that the
//! browser starts) hands the extension's messages to the running app.
//!
//! C++ uses a Boost message queue named `chatterino_gui` (`util/IpcQueue`);
//! here it is a named pipe on Windows and a Unix socket elsewhere. Each
//! message is its length (4 bytes, little-endian) and then the bytes, the
//! same framing the browser uses on the host's stdin.

use std::io::{self, Read, Write};

/// Messages bigger than this are refused (C++ caps them at 1 KiB; the
/// extension's are a few hundred bytes).
pub const MAX_MESSAGE: usize = 64 * 1024;

/// The pipe or socket's name, the same for every copy of the app run by
/// this user.
pub fn endpoint() -> String {
    let user: String = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\rusterino-browser-{user}")
    }
    #[cfg(not(windows))]
    {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
        dir.join(format!("rusterino-browser-{user}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Reads one framed message; `Ok(None)` at the end of the stream.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match reader.read_exact(&mut len) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message of {len} bytes is too big"),
        ));
    }
    let mut buf = vec![0; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// Writes one framed message and flushes it.
pub fn write_frame(writer: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "message too big"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()
}

/// The host's end: a connection to the app, opened again when it breaks.
#[derive(Default)]
pub struct Client {
    stream: Option<Stream>,
}

#[cfg(windows)]
type Stream = std::fs::File;
#[cfg(not(windows))]
type Stream = std::os::unix::net::UnixStream;

impl Client {
    /// Sends `bytes` to the app (`nm::client::sendMessage`). Lost when
    /// the app isn't running, like C++'s queue that isn't there.
    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        // A broken connection (the app restarted) gets one new try.
        for _ in 0..2 {
            if self.stream.is_none() {
                self.stream = Some(connect()?);
            }
            let stream = self.stream.as_mut().expect("just connected");
            match write_frame(stream, bytes) {
                Ok(()) => return Ok(()),
                Err(_) => self.stream = None,
            }
        }
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "app went away"))
    }
}

#[cfg(windows)]
fn connect() -> io::Result<Stream> {
    // Every pipe instance busy: wait a little for the app to make the next.
    const ERROR_PIPE_BUSY: i32 = 231;
    let name = endpoint();
    for _ in 0..20 {
        match std::fs::OpenOptions::new().write(true).open(&name) {
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => return other,
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "pipe busy"))
}

#[cfg(not(windows))]
fn connect() -> io::Result<Stream> {
    std::os::unix::net::UnixStream::connect(endpoint())
}

/// The app's end (`NativeMessagingServer::ReceiverThread::run`): accepts
/// hosts and calls `on_message` with each message they send. Runs until
/// the endpoint can't be served; while another copy of the app has it, waits
/// for that one to close (Windows).
pub async fn serve(name: String, on_message: impl Fn(Vec<u8>) + Send + Sync + 'static) {
    let on_message = std::sync::Arc::new(on_message);
    if let Err(err) = serve_inner(&name, on_message).await {
        tracing::warn!("browser extension: can't listen on {name}: {err}");
    }
}

#[cfg(windows)]
async fn serve_inner(
    name: &str,
    on_message: std::sync::Arc<impl Fn(Vec<u8>) + Send + Sync + 'static>,
) -> io::Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;
    // The first instance claims the name, so a second running app (or
    // anyone else) can't take messages meant for this one.
    let mut server = loop {
        let first = ServerOptions::new()
            .first_pipe_instance(true)
            .access_outbound(false)
            .create(name);
        match first {
            // Taken by another copy of the app. That may be the one this app
            // was just restarted from (an update): the name is free once the
            // browser's host notices that it's gone.
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                tracing::debug!("browser extension: {name} is taken; trying again");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
            other => break other?,
        }
    };
    loop {
        server.connect().await?;
        let client = server;
        server = ServerOptions::new().access_outbound(false).create(name)?;
        tokio::spawn(read_client(client, on_message.clone()));
    }
}

#[cfg(not(windows))]
async fn serve_inner(
    name: &str,
    on_message: std::sync::Arc<impl Fn(Vec<u8>) + Send + Sync + 'static>,
) -> io::Result<()> {
    // A socket file left by an app that didn't quit cleanly.
    if std::os::unix::net::UnixStream::connect(name).is_err() {
        let _ = std::fs::remove_file(name);
    }
    let listener = tokio::net::UnixListener::bind(name)?;
    loop {
        let (client, _) = listener.accept().await?;
        tokio::spawn(read_client(client, on_message.clone()));
    }
}

/// Reads one host's messages until it disconnects.
async fn read_client(
    mut client: impl tokio::io::AsyncRead + Unpin,
    on_message: std::sync::Arc<impl Fn(Vec<u8>) + Send + Sync>,
) {
    use tokio::io::AsyncReadExt;
    loop {
        let mut len = [0u8; 4];
        if client.read_exact(&mut len).await.is_err() {
            return;
        }
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_MESSAGE {
            tracing::warn!("browser extension: message of {len} bytes refused");
            return;
        }
        let mut buf = vec![0; len];
        if client.read_exact(&mut buf).await.is_err() {
            return;
        }
        on_message(buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"{}").unwrap();
        write_frame(&mut buf, b"hello").unwrap();
        assert_eq!(&buf[..4], &2u32.to_le_bytes());
        let mut reader = buf.as_slice();
        assert_eq!(read_frame(&mut reader).unwrap().unwrap(), b"{}");
        assert_eq!(read_frame(&mut reader).unwrap().unwrap(), b"hello");
        assert_eq!(read_frame(&mut reader).unwrap(), None);
    }

    #[test]
    fn huge_frames_are_refused() {
        let mut reader: &[u8] = &u32::MAX.to_le_bytes();
        assert!(read_frame(&mut reader).is_err());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn host_to_app() {
        let dir = std::env::temp_dir().join(format!("rusterino-ipc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = dir.join("s.sock").to_string_lossy().into_owned();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(serve(name.clone(), move |m| {
            let _ = tx.send(m);
        }));
        // Until the socket is up.
        let mut stream = loop {
            if let Ok(s) = std::os::unix::net::UnixStream::connect(&name) {
                break s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        write_frame(&mut stream, b"one").unwrap();
        write_frame(&mut stream, b"two").unwrap();
        assert_eq!(rx.recv().await.unwrap(), b"one");
        assert_eq!(rx.recv().await.unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
