//! Cold scrollback: a channel's older messages, kept on disk instead of
//! in memory.
//!
//! A channel with a big scrollback limit keeps only its newest messages
//! (the hot window, [`HOT_MESSAGES`]) as `Arc<Message>`s. Older ones move
//! into a [`ColdLog`]: they are written to a per-session file in blocks
//! and read back a block at a time when a view scrolls up to them or a
//! search, user card or filter walks through them. What stays in memory
//! per cold message is a share of one small block record.
//!
//! * **File.** One [`Pool`] file per running app, made of fixed-size slots
//!   ([`SLOT`] bytes). A block is as many messages as fit in a slot. Slots
//!   of dropped blocks are reused, so the file stops growing once the
//!   channels are full. The file is unlinked as soon as it is open (Unix)
//!   or opened delete-on-close (Windows), so it is gone when the app exits
//!   however it exits; [`Pool::create`] also clears leftovers.
//! * **Format.** Each message is written field by field with varints and
//!   length-prefixed strings (the `codec` module). Senders, channel names
//!   and badge lists are interned again when read. Emotes, third-party
//!   badges and cheermote tiers are shared records with images; messages
//!   refer to them by number in tables that stay in memory.
//! * **Changes.** Cold messages are never rewritten. Timeouts, bans,
//!   cleared chats and deletions that reach them are remembered in a small
//!   [`Overlay`] and applied whenever a block is read.
//! * **Failures.** A block that can't be written stays in memory as it
//!   was; the pool is tried again later. A block that can't be read back
//!   shows a placeholder line per message. Nothing here panics on bad
//!   data.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};

use crate::MessageId;
use crate::message::{Message, MessageKind};

mod codec;

use codec::{Memo, Reader, Tables, decode, encode};

/// How many of a channel's newest messages stay in memory once it uses
/// cold storage.
pub const HOT_MESSAGES: usize = 2000;

/// Channels whose scrollback limit is below this keep everything in
/// memory: there would be little to move out.
pub const MIN_LIMIT: usize = 2 * HOT_MESSAGES;

/// Bytes per slot of the pool file; a block is at most this long.
pub const SLOT: usize = 32 * 1024;

/// Decoded blocks a log keeps around, most recently used last. A view
/// shows messages from one or two blocks at a time.
const CACHED_BLOCKS: usize = 4;

/// How long the pool isn't written to after a write failed.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Deleted-message ids remembered for cold messages.
const MAX_DELETED: usize = 256;

/// What a message that couldn't be read back shows.
const UNREADABLE: &str = "This part of the scrollback could not be read back from disk.";

// ---------------------------------------------------------------------
// The pool file
// ---------------------------------------------------------------------

/// The session's scrollback file: fixed-size slots, shared by every
/// channel.
#[derive(Debug)]
pub struct Pool {
    state: Mutex<PoolState>,
}

#[derive(Debug)]
struct PoolState {
    file: File,
    path: PathBuf,
    /// Slots the file has had so far.
    slots: u32,
    /// Slots whose block was dropped.
    free: Vec<u32>,
    /// After a failed write: when to try the file again.
    retry_at: Option<Instant>,
    /// Makes writes fail, for tests.
    fail_writes: bool,
}

static POOL: Mutex<Option<Arc<Pool>>> = Mutex::new(None);

/// Turns cold storage on for channels with a big scrollback limit, with
/// the session file in `dir` (a folder in the cache directory). Until
/// this is called, channels keep every message in memory.
pub fn enable(dir: &Path) -> io::Result<()> {
    let pool = Pool::create(dir)?;
    *POOL.lock().unwrap_or_else(|e| e.into_inner()) = Some(pool);
    Ok(())
}

/// Stops new channels from using cold storage. Channels already using it
/// keep their file until they are dropped.
pub fn disable() {
    *POOL.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The pool [`enable`] made, if any.
pub fn pool() -> Option<Arc<Pool>> {
    POOL.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

const FILE_PREFIX: &str = "scrollback-";
const FILE_SUFFIX: &str = ".bin";

impl Pool {
    /// Creates the session file in `dir`, after removing the files other
    /// sessions left there. (A session that is still running has its file
    /// open, which keeps it usable: see the module docs.)
    pub fn create(dir: &Path) -> io::Result<Arc<Self>> {
        std::fs::create_dir_all(dir)?;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(FILE_PREFIX) && name.ends_with(FILE_SUFFIX) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = dir.join(format!(
            "{FILE_PREFIX}{}-{nanos:x}-{}{FILE_SUFFIX}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_DELETE_ON_CLOSE: Windows removes the file when the
            // app closes it or dies.
            options.custom_flags(0x0400_0000);
        }
        let file = options.open(&path)?;
        // The open file stays usable; its space is freed when the app
        // exits, cleanly or not.
        #[cfg(unix)]
        let _ = std::fs::remove_file(&path);
        Ok(Arc::new(Self {
            state: Mutex::new(PoolState {
                file,
                path,
                slots: 0,
                free: Vec::new(),
                retry_at: None,
                fail_writes: false,
            }),
        }))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes a block into a free slot and returns the slot.
    fn write(&self, bytes: &[u8]) -> io::Result<u32> {
        if bytes.len() > SLOT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "block larger than a slot",
            ));
        }
        let mut state = self.state();
        let now = Instant::now();
        if state.retry_at.is_some_and(|at| now < at) {
            return Err(io::Error::other("scrollback file failed recently"));
        }
        let reused = state.free.pop();
        let slot = reused.unwrap_or(state.slots);
        let result = if state.fail_writes {
            Err(io::Error::other("write failure requested"))
        } else {
            state
                .file
                .seek(SeekFrom::Start(u64::from(slot) * SLOT as u64))
                .and_then(|_| state.file.write_all(bytes))
        };
        match result {
            Ok(()) => {
                if reused.is_none() {
                    state.slots += 1;
                }
                state.retry_at = None;
                Ok(slot)
            }
            Err(e) => {
                if let Some(slot) = reused {
                    state.free.push(slot);
                }
                if state.retry_at.is_none() {
                    tracing::warn!(
                        "can't write scrollback to {}: {e}; keeping it in memory",
                        state.path.display()
                    );
                }
                state.retry_at = Some(now + RETRY_AFTER);
                Err(e)
            }
        }
    }

    fn read(&self, slot: u32, len: u32) -> io::Result<Vec<u8>> {
        let mut state = self.state();
        let mut bytes = vec![0; len as usize];
        state
            .file
            .seek(SeekFrom::Start(u64::from(slot) * SLOT as u64))?;
        state.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn free(&self, slot: u32) {
        self.state().free.push(slot);
    }

    /// The size the file has grown to, in bytes.
    pub fn file_size(&self) -> u64 {
        u64::from(self.state().slots) * SLOT as u64
    }

    /// Slots holding a block now.
    pub fn used_slots(&self) -> usize {
        let state = self.state();
        state.slots as usize - state.free.len()
    }

    /// Makes every write fail (or work again), like a full disk.
    #[doc(hidden)]
    pub fn fail_writes(&self, fail: bool) {
        let mut state = self.state();
        state.fail_writes = fail;
        state.retry_at = None;
    }
}

impl Drop for PoolState {
    fn drop(&mut self) {
        // Already gone on Unix; elsewhere this is the clean-exit removal.
        let _ = std::fs::remove_file(&self.path);
    }
}

// ---------------------------------------------------------------------
// Changes to cold messages
// ---------------------------------------------------------------------

/// The cold messages numbered below `before`, of those sent since `since`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reach {
    before: u64,
    since: Option<DateTime<Local>>,
}

impl Reach {
    fn has(&self, number: u64, msg: &Message) -> bool {
        number < self.before && self.since.is_none_or(|since| msg.time >= since)
    }

    /// Adds this to `all`, in place of what it covers. It is never lower
    /// than those before it, as numbers only go up.
    fn add_to(self, all: &mut Vec<Self>) {
        all.retain(|old| old.since < self.since);
        if all.last().is_none_or(|old| old.before < self.before) {
            all.push(self);
        }
    }
}

/// What timeouts, bans and cleared chats greyed out.
#[derive(Debug, Clone, Default)]
struct GreyedOut {
    /// `Channel::disableAllMessages`: every message there, except system
    /// lines and whispers.
    all: Vec<Reach>,
    /// By [`Message::timeout_key`]: the user's messages there (timeouts and
    /// bans).
    users: HashMap<Box<str>, Vec<Reach>>,
}

impl GreyedOut {
    fn is_empty(&self) -> bool {
        self.all.is_empty() && self.users.is_empty()
    }

    fn has(&self, number: u64, msg: &Message) -> bool {
        let reached = |all: &[Reach]| all.iter().any(|reach| reach.has(number, msg));
        let user = || {
            let key = msg.timeout_key().filter(|_| !self.users.is_empty())?;
            self.users.get(key).filter(|_| msg.goes_with_its_sender())
        };
        (reached(&self.all) && msg.goes_with_its_chat()) || user().is_some_and(|all| reached(all))
    }

    /// Drops what reaches only messages numbered below `first`.
    fn sweep(&mut self, first: u64) {
        self.all.retain(|reach| reach.before > first);
        self.users.retain(|_, all| {
            all.retain(|reach| reach.before > first);
            !all.is_empty()
        });
    }
}

/// Timeouts, cleared chats and deletions that reached cold messages.
/// Cold messages are numbered in the order they left the hot window; a
/// change applies to the ones that were cold when it happened.
#[derive(Debug, Clone, Default)]
struct Overlay {
    /// In the channel itself.
    here: GreyedOut,
    /// In the chats whose messages the channel shows with others' (`/mentions`
    /// and merged splits), by [`chat_key`].
    chats: HashMap<Box<str>, GreyedOut>,
    /// The users in `here` and `chats`, and how many there are when those
    /// are next swept of messages that are gone.
    users: usize,
    sweep_users_at: usize,
    /// Ids of deleted messages that weren't in the hot window, oldest
    /// first.
    deleted: VecDeque<MessageId>,
}

/// The chat `name` as [`Overlay::chats`] has it.
fn chat_key(name: &str) -> Cow<'_, str> {
    let name = name.trim_start_matches('#');
    match name.bytes().any(|b| b.is_ascii_uppercase()) {
        true => name.to_ascii_lowercase().into(),
        false => name.into(),
    }
}

impl Overlay {
    fn is_empty(&self) -> bool {
        self.here.is_empty() && self.chats.is_empty() && self.deleted.is_empty()
    }

    fn grey_out(&mut self, chat: Option<&str>, user: Option<&str>, reach: Reach) {
        let greyed_out = match chat {
            Some(chat) => self.chats.entry(chat_key(chat).into()).or_default(),
            None => &mut self.here,
        };
        match user {
            None => reach.add_to(&mut greyed_out.all),
            Some(user) => {
                let all = greyed_out.users.entry(user.into()).or_default();
                self.users += usize::from(all.is_empty());
                reach.add_to(all);
            }
        }
    }

    /// Whether message `number` looks different because of a change.
    fn changes(&self, number: u64, msg: &Message) -> (bool, bool) {
        let deleted = !msg.deleted
            && !self.deleted.is_empty()
            && msg.id.as_ref().is_some_and(|id| self.deleted.contains(id));
        let in_chat = || {
            let chats = Some(&self.chats).filter(|chats| !chats.is_empty())?;
            chats.get(&*chat_key(&msg.channel))
        };
        let greyed_out =
            || self.here.has(number, msg) || in_chat().is_some_and(|chat| chat.has(number, msg));
        (!msg.disabled && (deleted || greyed_out()), deleted)
    }

    fn apply_shared(&self, number: u64, msg: &mut Arc<Message>) {
        let (disabled, deleted) = self.changes(number, msg);
        if disabled || deleted {
            let msg = Arc::make_mut(msg);
            msg.disabled |= disabled;
            msg.deleted |= deleted;
        }
    }

    /// Drops what is about messages that are all gone, once in a while:
    /// `kept` are those that aren't.
    fn sweep(&mut self, kept: Range<u64>) {
        if kept.is_empty() {
            *self = Self::default();
            return;
        }
        self.here.all.retain(|reach| reach.before > kept.start);
        if self.users + self.chats.len() < self.sweep_users_at.max(64) {
            return;
        }
        self.here.sweep(kept.start);
        self.chats.retain(|_, chat| {
            chat.sweep(kept.start);
            !chat.is_empty()
        });
        let in_chats: usize = self.chats.values().map(|chat| chat.users.len()).sum();
        self.users = self.here.users.len() + in_chats;
        self.sweep_users_at = (self.users + self.chats.len()) * 2;
    }

    /// About how many bytes this takes.
    fn memory(&self) -> usize {
        self.chats.len() * std::mem::size_of::<GreyedOut>()
            + self.users * (64 + std::mem::size_of::<Reach>())
            + self.deleted.len() * std::mem::size_of::<MessageId>()
    }
}

// ---------------------------------------------------------------------
// The log
// ---------------------------------------------------------------------

/// When the first chat message of `messages`, oldest first, was sent. Lines
/// of the app's own have the time of this computer, which can be another.
pub(crate) fn oldest_time<'a>(
    messages: impl IntoIterator<Item = &'a Arc<Message>>,
) -> Option<DateTime<Local>> {
    let mut messages = messages.into_iter();
    let first = messages.find(|m| m.kind == MessageKind::Chat);
    first.map(|m| m.time)
}

/// Some cold messages in a row: on disk, or still in memory when they
/// couldn't be written.
#[derive(Debug)]
struct Block {
    /// The number of its first message.
    first: u64,
    count: u32,
    /// The lowest and highest message seq in it.
    seqs: (u64, u64),
    /// When its oldest chat message was sent.
    since: Option<DateTime<Local>>,
    store: Store,
}

#[derive(Debug)]
enum Store {
    Disk {
        pool: Arc<Pool>,
        slot: u32,
        len: u32,
    },
    Memory(Box<[Arc<Message>]>),
}

impl Drop for Block {
    fn drop(&mut self) {
        if let Store::Disk { pool, slot, .. } = &self.store {
            pool.free(*slot);
        }
    }
}

type Decoded = Arc<[Arc<Message>]>;

/// A channel's cold messages, oldest first. Each has a number: the first
/// message that ever went cold is 0, the next 1, and so on; numbers are
/// never reused, so views can remember them ([`ColdLog::range`]).
///
/// A clone is a snapshot: it shares the blocks (and keeps their slots in
/// use) but later changes to one don't show in the other.
#[derive(Debug, Default)]
pub struct ColdLog {
    pool: Option<Arc<Pool>>,
    /// Whether the channel moves messages here.
    active: bool,
    blocks: VecDeque<Arc<Block>>,
    /// The newest cold messages, not yet in a block, and their encoding.
    tail: Vec<Arc<Message>>,
    pending: Vec<u8>,
    first: u64,
    end: u64,
    tables: Arc<Mutex<Tables>>,
    overlay: Overlay,
    /// Blocks read lately, by first number, most recently used last.
    cache: Mutex<Vec<(u64, Decoded)>>,
    /// Blocks kept in memory because writing them failed.
    in_memory: usize,
    /// Counts changes made to the messages (timeouts, deletions).
    changes: u64,
}

impl Clone for ColdLog {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            active: self.active,
            blocks: self.blocks.clone(),
            tail: self.tail.clone(),
            pending: self.pending.clone(),
            first: self.first,
            end: self.end,
            tables: self.tables.clone(),
            overlay: self.overlay.clone(),
            cache: Mutex::new(Vec::new()),
            in_memory: self.in_memory,
            changes: self.changes,
        }
    }
}

impl ColdLog {
    /// Starts taking messages, written to `pool` (`None` keeps the blocks
    /// in memory).
    pub fn activate(&mut self, pool: Option<Arc<Pool>>) {
        self.pool = pool;
        self.active = true;
    }

    /// Whether the channel moves messages here.
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn len(&self) -> usize {
        (self.end - self.first) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.end == self.first
    }

    /// The numbers of the messages held.
    pub fn range(&self) -> Range<u64> {
        self.first..self.end
    }

    /// Blocks kept in memory because the file couldn't be written.
    pub fn blocks_in_memory(&self) -> usize {
        self.in_memory
    }

    fn tail_start(&self) -> u64 {
        self.end - self.tail.len() as u64
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Vec<(u64, Decoded)>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds the message that just left the hot window.
    pub fn push(&mut self, msg: Arc<Message>) {
        let before = self.pending.len();
        {
            let mut tables = self.tables.lock().unwrap_or_else(|e| e.into_inner());
            encode(&msg, &mut self.pending, &mut tables);
        }
        if self.pending.len() > SLOT && before > 0 {
            // It doesn't fit with the others: they go out first.
            let own = self.pending.split_off(before);
            self.flush();
            self.pending = own;
        }
        self.tail.push(msg);
        self.end += 1;
        if self.pending.len() >= SLOT {
            self.flush();
        }
    }

    /// Makes a block of the tail.
    fn flush(&mut self) {
        if self.tail.is_empty() {
            self.pending.clear();
            return;
        }
        let seqs = self
            .tail
            .iter()
            .fold((u64::MAX, 0), |(lo, hi), m| (lo.min(m.seq), hi.max(m.seq)));
        let written = match &self.pool {
            Some(pool) if self.pending.len() <= SLOT => pool
                .write(&self.pending)
                .ok()
                .map(|slot| (pool.clone(), slot)),
            _ => None,
        };
        let since = oldest_time(&self.tail);
        let first = self.tail_start();
        let count = self.tail.len() as u32;
        let store = match written {
            Some((pool, slot)) => {
                self.tail.clear();
                Store::Disk {
                    pool,
                    slot,
                    len: self.pending.len() as u32,
                }
            }
            None => {
                self.in_memory += 1;
                Store::Memory(std::mem::take(&mut self.tail).into())
            }
        };
        self.pending.clear();
        self.blocks.push_back(Arc::new(Block {
            first,
            count,
            seqs,
            since,
            store,
        }));
    }

    /// Forgets the oldest `n` messages.
    pub fn drop_front(&mut self, n: usize) {
        self.first = (self.first + n as u64).min(self.end);
        while self
            .blocks
            .front()
            .is_some_and(|b| b.first + u64::from(b.count) <= self.first)
        {
            if let Some(block) = self.blocks.pop_front() {
                if matches!(block.store, Store::Memory(_)) {
                    self.in_memory -= 1;
                }
                self.cache().retain(|(first, _)| *first != block.first);
            }
        }
        let tail_start = self.tail_start();
        if self.first > tail_start {
            // Part of the tail went too; write the rest out again.
            self.tail.drain(..(self.first - tail_start) as usize);
            self.pending.clear();
            let mut tables = self.tables.lock().unwrap_or_else(|e| e.into_inner());
            for msg in &self.tail {
                encode(msg, &mut self.pending, &mut tables);
            }
        }
        self.overlay.sweep(self.first..self.end);
    }

    /// Forgets every message. Numbers go on from where they were.
    pub fn clear(&mut self) {
        self.drop_front(self.len());
    }

    fn overlay_changed(&mut self) {
        self.changes += 1;
        self.cache().clear();
    }

    /// Goes up whenever a timeout, cleared chat or deletion changes how
    /// some of the messages look.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Greys out the cold messages of `user`, a [`Message::timeout_key`] (a
    /// timeout or ban), or everyone's (`Channel::disableAllMessages`): in a
    /// channel that shows more than one chat only those from `chat`, and
    /// with `since` only what was sent from then on.
    pub fn grey_out(
        &mut self,
        chat: Option<&str>,
        user: Option<&str>,
        since: Option<DateTime<Local>>,
    ) {
        if self.is_empty() {
            return;
        }
        let before = self.end;
        self.overlay.grey_out(chat, user, Reach { before, since });
        let tail_start = self.tail_start();
        for (number, msg) in (tail_start..).zip(&mut self.tail) {
            self.overlay.apply_shared(number, msg);
        }
        self.overlay_changed();
    }

    /// Marks the cold message with this id deleted. Returns it if it was
    /// at hand without reading the file; otherwise it is marked when its
    /// block is next read, if it is here at all.
    pub fn delete(&mut self, id: &str) -> Option<Arc<Message>> {
        if self.is_empty() {
            return None;
        }
        let id = MessageId::new(id);
        if !self.overlay.deleted.contains(&id) {
            if self.overlay.deleted.len() == MAX_DELETED {
                self.overlay.deleted.pop_front();
            }
            self.overlay.deleted.push_back(id.clone());
        }
        self.overlay_changed();
        let msg = self.tail.iter_mut().find(|m| m.id.as_ref() == Some(&id))?;
        let changed = Arc::make_mut(msg);
        changed.disabled = true;
        changed.deleted = true;
        Some(msg.clone())
    }

    fn block_of(&self, number: u64) -> Option<&Arc<Block>> {
        let i = self
            .blocks
            .partition_point(|b| b.first + u64::from(b.count) <= number);
        self.blocks.get(i).filter(|b| b.first <= number)
    }

    /// Reads a block, with the overlay applied.
    fn load(&self, block: &Block, memo: &mut Memo) -> Decoded {
        let mut messages: Vec<Arc<Message>> = match &block.store {
            Store::Memory(messages) => messages.to_vec(),
            Store::Disk { pool, slot, len } => {
                let decoded = pool
                    .read(*slot, *len)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| {
                        let tables = self.tables.lock().unwrap_or_else(|e| e.into_inner());
                        let mut reader = Reader::new(&bytes, &tables, memo);
                        let mut messages = Vec::with_capacity(block.count as usize);
                        for _ in 0..block.count {
                            messages.push(Arc::new(
                                decode(&mut reader).ok_or("it is damaged".to_owned())?,
                            ));
                        }
                        Ok(messages)
                    });
                match decoded {
                    Ok(messages) => messages,
                    Err(e) => {
                        tracing::warn!(
                            "can't read {} scrollback messages back from disk: {e}",
                            block.count
                        );
                        // Each line gets a seq of its own from the
                        // block's range, as views tell messages apart
                        // by seq.
                        let placeholder = Message::system(UNREADABLE);
                        (0..u64::from(block.count))
                            .map(|i| {
                                let mut line = placeholder.clone();
                                line.seq = (block.seqs.0 + i).min(block.seqs.1);
                                Arc::new(line)
                            })
                            .collect()
                    }
                }
            }
        };
        if !self.overlay.is_empty() {
            for (i, msg) in messages.iter_mut().enumerate() {
                self.overlay.apply_shared(block.first + i as u64, msg);
            }
        }
        messages.into()
    }

    /// A block's messages, from the cache if it was read lately.
    fn decoded(&self, block: &Block, keep: bool, memo: &mut Memo) -> Decoded {
        let mut cache = self.cache();
        if let Some(i) = cache.iter().position(|(first, _)| *first == block.first) {
            let hit = cache.remove(i);
            let messages = hit.1.clone();
            cache.push(hit);
            return messages;
        }
        drop(cache);
        let messages = self.load(block, memo);
        if keep {
            let mut cache = self.cache();
            if cache.len() >= CACHED_BLOCKS {
                cache.remove(0);
            }
            cache.push((block.first, messages.clone()));
        }
        messages
    }

    /// Message `number`, reading its block if needed. The block stays in
    /// memory for a while: views ask for the messages around it next.
    pub fn get(&self, number: u64) -> Option<Arc<Message>> {
        if !self.range().contains(&number) {
            return None;
        }
        let tail_start = self.tail_start();
        if number >= tail_start {
            return self.tail.get((number - tail_start) as usize).cloned();
        }
        let block = self.block_of(number)?;
        self.decoded(block, true, &mut Memo::default())
            .get((number - block.first) as usize)
            .cloned()
    }

    /// Applies the timeouts and deletions made since `msg` (message
    /// `number`) was read, without reading it again.
    pub fn apply_changes(&self, number: u64, msg: &mut Arc<Message>) {
        self.overlay.apply_shared(number, msg);
    }

    /// The highest seq of the messages here, if there are any. (A block
    /// partly dropped still counts with all its messages.)
    pub fn max_seq(&self) -> Option<u64> {
        self.blocks
            .iter()
            .map(|b| b.seqs.1)
            .chain(self.tail.iter().map(|m| m.seq))
            .max()
    }

    /// When the oldest chat message here was sent, without reading the file:
    /// of a block partly dropped, the oldest it ever had.
    pub(crate) fn oldest_time(&self) -> Option<DateTime<Local>> {
        let blocks = self.blocks.iter().find_map(|block| block.since);
        blocks.or_else(|| oldest_time(&self.tail))
    }

    /// The newest message here.
    pub fn newest(&self) -> Option<Arc<Message>> {
        self.get(self.end.checked_sub(1)?)
    }

    /// Calls `f` with each message numbered in `range`, oldest first,
    /// reading block after block without keeping them.
    pub fn for_each(&self, range: Range<u64>, f: &mut dyn FnMut(u64, &Arc<Message>)) {
        let start = range.start.max(self.first);
        let end = range.end.min(self.end);
        if start >= end {
            return;
        }
        let from = self
            .blocks
            .partition_point(|b| b.first + u64::from(b.count) <= start);
        let mut memo = Memo::default();
        for block in self.blocks.iter().skip(from) {
            if block.first >= end {
                break;
            }
            let messages = self.decoded(block, false, &mut memo);
            for (i, msg) in messages.iter().enumerate() {
                let number = block.first + i as u64;
                if number >= start && number < end {
                    f(number, msg);
                }
            }
        }
        let tail_start = self.tail_start();
        for (i, msg) in self.tail.iter().enumerate() {
            let number = tail_start + i as u64;
            if number >= start && number < end {
                f(number, msg);
            }
        }
    }

    /// The cold message with this seq.
    pub fn find_seq(&self, seq: u64) -> Option<Arc<Message>> {
        if let Some(found) = self.tail.iter().rev().find(|m| m.seq == seq) {
            return Some(found.clone());
        }
        for block in self.blocks.iter().rev() {
            let end = block.first + u64::from(block.count);
            if end <= self.first {
                break;
            }
            if (block.seqs.0..=block.seqs.1).contains(&seq) {
                let messages = self.decoded(block, true, &mut Memo::default());
                let from = self.first.saturating_sub(block.first) as usize;
                if let Some(found) = messages.iter().skip(from).find(|m| m.seq == seq) {
                    return Some(found.clone());
                }
            }
        }
        None
    }

    /// The cold message with this id, if it is in memory: not yet
    /// written, or in a block that was read lately.
    pub fn find_id_at_hand(&self, id: &str) -> Option<Arc<Message>> {
        if self.is_empty() {
            return None;
        }
        if let Some(found) = self.tail.iter().rev().find(|m| m.has_id(id)) {
            return Some(found.clone());
        }
        let cache = self.cache();
        cache.iter().rev().find_map(|(first, messages)| {
            let from = self.first.saturating_sub(*first) as usize;
            messages.iter().skip(from).find(|m| m.has_id(id)).cloned()
        })
    }

    /// The cold message with this id, reading block after block from the
    /// newest one on.
    pub fn find_id(&self, id: &str) -> Option<Arc<Message>> {
        let mut memo = Memo::default();
        self.find_id_at_hand(id).or_else(|| {
            self.blocks.iter().rev().find_map(|block| {
                let from = self.first.saturating_sub(block.first) as usize;
                let messages = self.decoded(block, false, &mut memo);
                messages.iter().skip(from).find(|m| m.has_id(id)).cloned()
            })
        })
    }

    /// Bytes of memory the log itself takes, without the decoded blocks
    /// a view is looking at: block records, the unwritten tail's
    /// encoding, and the overlay.
    pub fn memory_overhead(&self) -> usize {
        self.blocks.capacity() * std::mem::size_of::<Arc<Block>>()
            + self.blocks.len() * (std::mem::size_of::<Block>() + 16)
            + self.pending.capacity()
            + self.tail.capacity() * std::mem::size_of::<Arc<Message>>()
            + self.overlay.memory()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::intern;

    /// A pool in a fresh folder under the temp dir.
    pub(crate) fn test_pool(name: &str) -> Arc<Pool> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "chatterino-cold-test-{}-{name}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        Pool::create(&dir).unwrap()
    }

    pub(crate) fn chat(login: &str, id: &str, text: &str) -> Message {
        let mut m = Message::system(text);
        m.kind = MessageKind::Chat;
        m.no_notification = false;
        m.set_sender(Some(login), &login.to_uppercase(), Some("123"));
        m.id = Some(MessageId::new(id));
        m.channel = intern::str("chan");
        m
    }

    fn log(pool: &Arc<Pool>) -> ColdLog {
        let mut log = ColdLog::default();
        log.activate(Some(pool.clone()));
        log
    }

    fn numbered(i: usize) -> Arc<Message> {
        let mut m = chat(
            if i % 2 == 0 { "even" } else { "odd" },
            &format!("id{i}"),
            &format!("message {i} {}", "padding ".repeat(20)),
        );
        m.seq = 1000 + i as u64;
        Arc::new(m)
    }

    #[test]
    fn messages_go_to_disk_in_blocks_and_come_back() {
        let pool = test_pool("blocks");
        let mut log = log(&pool);
        let all: Vec<_> = (0..2000).map(numbered).collect();
        for m in &all {
            log.push(m.clone());
        }
        assert_eq!(log.len(), 2000);
        assert!(log.blocks.len() > 5, "{} blocks", log.blocks.len());
        assert_eq!(pool.used_slots(), log.blocks.len());
        assert!(log.tail.len() < 2000 / log.blocks.len() * 2);
        assert_eq!(log.blocks_in_memory(), 0);
        for (i, m) in all.iter().enumerate() {
            assert_eq!(log.get(i as u64).as_deref(), Some(&**m), "message {i}");
        }
        assert_eq!(log.get(2000), None);
        let mut seen = Vec::new();
        log.for_each(500..1500, &mut |n, m| seen.push((n, m.seq)));
        assert_eq!(seen.len(), 1000);
        assert_eq!(seen[0], (500, 1500));
        assert_eq!(seen[999], (1499, 2499));
        assert_eq!(log.find_seq(1000 + 1234).unwrap().text, all[1234].text);
        assert!(log.find_seq(5).is_none());
        // Few blocks stay decoded.
        assert!(log.cache().len() <= CACHED_BLOCKS);
    }

    #[test]
    fn dropped_blocks_free_their_slots_for_new_ones() {
        let pool = test_pool("reuse");
        let mut log = log(&pool);
        for i in 0..1000 {
            log.push(numbered(i));
        }
        let size = pool.file_size();
        for i in 1000..6000 {
            log.push(numbered(i));
            log.drop_front(1);
        }
        assert_eq!(log.len(), 1000);
        assert_eq!(log.range(), 5000..6000);
        assert_eq!(log.get(4999), None);
        assert_eq!(log.get(5000).unwrap().seq, 6000);
        assert!(pool.file_size() <= size + 2 * SLOT as u64);

        // A snapshot keeps its blocks' slots.
        let snapshot = log.clone();
        let used = pool.used_slots();
        log.clear();
        assert!(log.is_empty());
        assert_eq!(pool.used_slots(), used);
        assert_eq!(snapshot.get(5000).unwrap().seq, 6000);
        drop(snapshot);
        assert_eq!(pool.used_slots(), 0);
        // Numbers go on.
        log.push(numbered(0));
        assert_eq!(log.range(), 6000..6001);
    }

    #[test]
    fn dropping_into_the_tail_keeps_the_rest() {
        let pool = test_pool("tail");
        let mut log = log(&pool);
        for i in 0..10 {
            log.push(numbered(i));
        }
        log.drop_front(4);
        assert_eq!(log.range(), 4..10);
        assert_eq!(log.get(4).unwrap().seq, 1004);
        for i in 10..1000 {
            log.push(numbered(i));
        }
        assert_eq!(log.get(4).unwrap().seq, 1004);
        assert_eq!(log.get(999).unwrap().seq, 1999);
    }

    #[test]
    fn knows_when_its_oldest_message_was_sent() {
        let pool = test_pool("oldest");
        let mut log = log(&pool);
        assert_eq!(log.oldest_time(), None);
        log.push(Arc::new(Message::system("Joined the chat.")));
        assert_eq!(log.oldest_time(), None);
        let start = Local::now() - chrono::TimeDelta::days(1);
        let time = |i: usize| start + chrono::TimeDelta::seconds(i as i64);
        for i in 0..1000 {
            let mut m = Arc::unwrap_or_clone(numbered(i));
            m.time = time(i);
            log.push(Arc::new(m));
            assert_eq!(log.oldest_time(), Some(time(0)));
        }
        // The second block begins with this one, after the line above.
        let second = log.blocks[1].first as usize;
        log.drop_front(second - 1);
        assert_eq!(log.oldest_time(), Some(time(0)));
        log.drop_front(1);
        assert_eq!(log.oldest_time(), Some(time(second - 1)));
        assert!(!log.tail.is_empty());
        log.drop_front(log.len() - 1);
        assert_eq!(log.oldest_time(), Some(time(999)));
    }

    #[test]
    fn a_failed_write_keeps_the_block_in_memory() {
        let pool = test_pool("fail");
        let mut log = log(&pool);
        pool.fail_writes(true);
        for i in 0..1000 {
            log.push(numbered(i));
        }
        assert!(log.blocks_in_memory() > 0);
        assert_eq!(log.blocks_in_memory(), log.blocks.len());
        assert_eq!(pool.used_slots(), 0);
        pool.fail_writes(false);
        for i in 1000..2000 {
            log.push(numbered(i));
        }
        assert!(pool.used_slots() > 0);
        // Nothing was lost either way.
        for i in 0..2000 {
            assert_eq!(log.get(i).unwrap().seq, 1000 + i);
        }
        log.drop_front(1500);
        assert_eq!(log.blocks_in_memory(), 0);
    }

    #[test]
    fn an_unreadable_block_shows_placeholders() {
        let pool = test_pool("unreadable");
        let mut log = log(&pool);
        for i in 0..1000 {
            log.push(numbered(i));
        }
        // Someone truncated the file.
        pool.state().file.set_len(0).unwrap();
        let m = log.get(3).unwrap();
        assert_eq!(&*m.text, UNREADABLE);
        assert_eq!(m.kind, MessageKind::System);
        // Each line has its own seq, from the ones the block held.
        let block = log.blocks[0].clone();
        let mut seqs = Vec::new();
        log.for_each(0..u64::from(block.count), &mut |_, m| seqs.push(m.seq));
        let expected: Vec<u64> = (0..u64::from(block.count)).map(|i| 1000 + i).collect();
        assert_eq!(seqs, expected);
        assert_eq!(&*log.find_seq(1002).unwrap().text, UNREADABLE);
        // The tail is still in memory.
        assert_eq!(log.get(999).unwrap().seq, 1999);
    }

    #[test]
    fn timeouts_and_deletions_reach_cold_messages() {
        let pool = test_pool("overlay");
        let mut log = log(&pool);
        for i in 0..1000 {
            log.push(numbered(i));
        }
        assert!(!log.get(0).unwrap().disabled);
        log.grey_out(None, Some("even"), None);
        assert!(log.get(0).unwrap().disabled);
        assert!(!log.get(1).unwrap().disabled);
        // In the tail too.
        assert!(log.get(998).unwrap().disabled);
        assert!(!log.get(999).unwrap().disabled);
        // Later messages from the user are untouched.
        for i in 1000..2000 {
            log.push(numbered(i));
        }
        assert!(log.get(998).unwrap().disabled);
        assert!(!log.get(1000).unwrap().disabled);

        // A deletion far back is applied when the block is read.
        assert!(log.delete("id1").is_none());
        let deleted = log.get(1).unwrap();
        assert!(deleted.deleted && deleted.disabled);
        assert!(!log.get(3).unwrap().deleted);
        // One in the tail is found at once.
        let found = log.delete("id1999").unwrap();
        assert!(found.deleted);
        assert!(log.get(1999).unwrap().deleted);

        log.grey_out(None, None, None);
        let mut enabled = 0;
        log.for_each(0..2000, &mut |_, m| enabled += usize::from(!m.disabled));
        assert_eq!(enabled, 0);
        log.push(numbered(2000));
        assert!(!log.get(2000).unwrap().disabled);

        // Once the messages are gone, so are the notes about them.
        log.drop_front(2001);
        assert!(log.overlay.is_empty());
    }

    fn second(n: i64) -> Option<DateTime<Local>> {
        Some(DateTime::from_timestamp(n, 0)?.into())
    }

    /// The numbers of the messages `log` shows greyed out.
    fn greyed_out(log: &ColdLog) -> Vec<u64> {
        let mut out = Vec::new();
        log.for_each(log.range(), &mut |n, m| out.extend(m.disabled.then_some(n)));
        out
    }

    #[test]
    fn chats_shown_together_are_told_apart() {
        let pool = test_pool("chats");
        let mut log = log(&pool);
        // Two users in each of two chats: "one" has 0, 1, 4, 5, ...
        let push = |log: &mut ColdLog, i: usize| {
            let mut m = Arc::unwrap_or_clone(numbered(i));
            m.channel = intern::str(["#one", "youtube:UCtwo"][i / 2 % 2]);
            m.time = second(i as i64).unwrap();
            let user = m.sender.login.clone();
            m.set_user_id(user.as_deref());
            log.push(Arc::new(m));
        };
        for i in 0..1000 {
            push(&mut log, i);
        }
        assert!(log.blocks.len() > 2 && !log.tail.is_empty());
        log.grey_out(Some("One"), Some("even"), None);
        let mut expected: Vec<u64> = (0..1000).filter(|i| i % 4 == 0).collect();
        assert_eq!(greyed_out(&log), expected);
        // Only what the chat still had: from 900 on.
        log.grey_out(Some("youtube:UCtwo"), Some("odd"), second(900));
        expected.extend((900..1000).filter(|i| i % 4 == 3));
        expected.sort_unstable();
        assert_eq!(greyed_out(&log), expected);
        // Later messages stay as they are.
        for i in 1000..1100 {
            push(&mut log, i);
        }
        assert_eq!(greyed_out(&log), expected);
        // A second timeout has no say in what the first one did.
        log.grey_out(Some("youtube:UCtwo"), Some("odd"), second(1050));
        expected.extend((1050..1100).filter(|i| i % 4 == 3));
        assert_eq!(greyed_out(&log), expected);
        log.grey_out(Some("youtube:UCtwo"), None, second(1050));
        expected.extend((1050..1100).filter(|i| i % 4 == 2));
        expected.sort_unstable();
        assert_eq!(greyed_out(&log), expected);
    }

    #[test]
    fn a_cleared_chat_spares_the_same_lines_on_disk_as_in_memory() {
        let lines = || {
            let mut whisper = chat("odd", "w", "psst");
            whisper.set_whisper_to(Some("me"));
            let mut redeemed = Message::system("odd redeemed Hydrate 500");
            redeemed.words.clear();
            redeemed.set_header(Some(crate::message::Header {
                kind: crate::message::HeaderKind::ChannelPointReward,
                words: Vec::new(),
                reward: None,
            }));
            assert!(redeemed.is_redemption_line());
            [
                chat("odd", "c", "hi"),
                Message::system("x"),
                whisper,
                redeemed,
            ]
        };
        let greyed_out = |hot: usize| {
            let mut c = channel("spared", 1000, hot);
            lines().into_iter().for_each(|m| c.push(m));
            assert_eq!(c.cold().is_empty(), hot > 1);
            // The last one is in memory either way.
            c.push(Message::system("end"));
            c.disable_all_messages();
            let mut out = Vec::new();
            c.for_each_message(&mut |m| out.push(m.disabled));
            out
        };
        assert_eq!(greyed_out(100), [true, false, false, true, false]);
        assert_eq!(greyed_out(1), greyed_out(100));
    }

    #[test]
    fn notes_about_many_users_go_with_their_messages() {
        let pool = test_pool("notes");
        let mut log = log(&pool);
        for i in 0..5000 {
            log.push(numbered(i));
            let chat = format!("chat{}", i % 7);
            // Someone new each time, and someone who comes back.
            log.grey_out(Some(&chat), Some(&format!("user{i}")), None);
            log.grey_out(Some(&chat), Some("again"), None);
            log.grey_out(Some(&chat), None, None);
            if i >= 100 {
                log.drop_front(1);
            }
        }
        let overlay = &log.overlay;
        assert_eq!(overlay.chats.len(), 7);
        let users = overlay.chats.values().map(|chat| chat.users.len());
        assert_eq!(users.sum::<usize>(), overlay.users);
        assert!(overlay.users < 300, "{}", overlay.users);
        let again = overlay.chats.values().map(|chat| &chat.users["again"]);
        assert!(again.into_iter().all(|all| all.len() == 1));
        log.clear();
        assert!(log.overlay.is_empty());
        assert_eq!(log.overlay.users, 0);
    }

    #[test]
    fn repeated_changes_leave_only_what_still_says_something() {
        let reach = |before, since| Reach { before, since };
        let mut all = Vec::new();
        let mut add = |new: Reach| {
            new.add_to(&mut all);
            all.clone()
        };
        assert_eq!(add(reach(5, second(1))), [reach(5, second(1))]);
        assert_eq!(add(reach(5, second(2))), [reach(5, second(1))], "says less");
        assert_eq!(add(reach(6, second(1))), [reach(6, second(1))], "says more");
        let both = [reach(6, second(1)), reach(8, second(3))];
        assert_eq!(add(reach(8, second(3))), both);
        assert_eq!(add(reach(8, None)), [reach(8, None)], "says it all");
        assert_eq!(add(reach(8, second(9))), [reach(8, None)]);
    }

    #[test]
    fn a_new_pool_clears_leftover_files() {
        let dir = std::env::temp_dir().join(format!(
            "chatterino-cold-test-{}-leftover",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("scrollback-1-abc-0.bin");
        let other = dir.join("keep.txt");
        std::fs::write(&stale, b"old").unwrap();
        std::fs::write(&other, b"mine").unwrap();
        let pool = Pool::create(&dir).unwrap();
        assert!(!stale.exists());
        assert!(other.exists());
        assert_eq!(pool.file_size(), 0);
        drop(pool);
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["keep.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    use crate::Channel;
    use crate::moderation::{ModerationOptions, TimeoutStackStyle};

    /// A channel keeping `hot` messages in memory and `limit` in all.
    pub(crate) fn channel(name: &str, limit: usize, hot: usize) -> Channel {
        let mut c = Channel::with_limit("c", limit);
        c.use_cold_storage(Some(test_pool(name)), hot);
        c
    }

    pub(crate) fn texts(c: &Channel) -> Vec<String> {
        let mut all = Vec::new();
        c.for_each_message(&mut |m| all.push(m.text.to_string()));
        all
    }

    pub(crate) fn user_message(c: &mut Channel, i: usize) {
        let who = if i % 2 == 0 { "even" } else { "odd" };
        c.push(chat(who, &format!("id{i}"), &format!("message {i}")));
    }

    #[test]
    fn a_channel_keeps_only_its_newest_messages_in_memory() {
        let mut c = channel("hot", 1000, 100);
        for i in 0..1500 {
            user_message(&mut c, i);
        }
        assert_eq!(c.messages.len(), 100);
        assert_eq!(c.total_len(), 1000);
        assert_eq!(c.cold().range(), 500..1400);
        let all = texts(&c);
        assert_eq!(all.len(), 1000);
        assert_eq!(all[0], "message 500");
        assert_eq!(all[999], "message 1499");
        let log = c.message_log();
        assert_eq!((log.cold_first, log.cold_end), (500, 1400));
        assert_eq!(log.popped, 1400);

        assert!(c.find_message("id505").is_none(), "only on disk");
        assert_eq!(&*c.look_up_message("id505").unwrap().text, "message 505");
        assert!(c.look_up_message("id495").is_none(), "forgotten");

        let old = c.cold().get(600).unwrap();
        assert_eq!(&*old.text, "message 600");
        assert_eq!(c.message_by_seq(old.seq).unwrap().text, old.text);
        let new = c.messages[50].clone();
        assert!(Arc::ptr_eq(&c.message_by_seq(new.seq).unwrap(), &new));

        // A smaller limit drops the oldest, cold ones first.
        c.set_limit(300);
        assert_eq!((c.messages.len(), c.total_len()), (100, 300));
        assert_eq!(texts(&c)[0], "message 1200");
        c.set_limit(40);
        assert_eq!((c.messages.len(), c.total_len()), (40, 40));
        assert!(c.cold().is_empty());
        assert_eq!(texts(&c)[0], "message 1460");
        // And a bigger one fills up again.
        c.set_limit(1000);
        for i in 1500..1700 {
            user_message(&mut c, i);
        }
        assert_eq!((c.messages.len(), c.total_len()), (100, 240));
        assert_eq!(texts(&c)[0], "message 1460");
    }

    #[test]
    fn moderation_reaches_messages_on_disk() {
        let mut c = channel("moderation", 5000, 50);
        for i in 0..2000 {
            user_message(&mut c, i);
        }
        let mut timeout = Message::system("even has been timed out for 10m.");
        timeout.timeout = true;
        timeout.moderation_action = true;
        timeout.set_timeout_user(Some("even"));
        c.add_or_replace_timeout(timeout, TimeoutStackStyle::StackHard);
        let mut disabled = (0, 0);
        c.for_each_message(&mut |m| match m.sender_login() {
            Some("even") => {
                assert!(m.disabled, "{}", m.text);
                disabled.0 += 1;
            }
            _ => {
                assert!(!m.disabled, "{}", m.text);
                disabled.1 += 1;
            }
        });
        assert_eq!(disabled, (1000, 1001));

        // A deleted message that is far back gets no line, but is marked.
        let options = ModerationOptions {
            show_deletions: true,
            ..ModerationOptions::default()
        };
        let before = c.total_len();
        assert!(!c.delete_message("id3", &options));
        assert_eq!(c.total_len(), before);
        let mut deleted = Vec::new();
        c.for_each_message(&mut |m| {
            if m.deleted {
                deleted.push(m.text.to_string());
            }
        });
        assert_eq!(deleted, ["message 3"]);

        c.disable_all_messages();
        let mut enabled = Vec::new();
        c.for_each_message(&mut |m| {
            if !m.disabled {
                enabled.push(m.kind);
            }
        });
        assert_eq!(enabled, [MessageKind::System]);
    }

    #[test]
    fn history_stays_out_once_messages_are_on_disk() {
        let mut c = channel("history", 1000, 10);
        for i in 0..5 {
            user_message(&mut c, i);
        }
        c.add_messages_at_start(vec![Message::system("old 1"), Message::system("old 2")]);
        assert_eq!(texts(&c)[..3], ["old 1", "old 2", "message 0"]);
        for i in 5..50 {
            user_message(&mut c, i);
        }
        assert!(!c.cold().is_empty());
        c.add_messages_at_start(vec![Message::system("older")]);
        assert_eq!(c.total_len(), 52);
        assert_eq!(texts(&c)[0], "old 1");
        // Filling a gap moves what no longer fits in memory to disk.
        let mut missing = chat("odd", "gap", "gap");
        missing.time = c.messages[3].time;
        c.fill_in_missing_messages(vec![missing]);
        assert_eq!(c.messages.len(), 10);
        assert_eq!(c.total_len(), 53);
        let all = texts(&c);
        assert_eq!(all.iter().filter(|t| *t == "gap").count(), 1);
    }
}
