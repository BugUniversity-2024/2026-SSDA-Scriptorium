//! Real-time co-editing: one live room per open file.
//!
//! A room holds the authoritative Yjs document (the `yrs` CRDT) of one working-copy file and the
//! awareness state (who is connected, where their cursor is). Browsers speak the y-websocket
//! protocol: every binary message is decoded here, applied to the room's document, and relayed to
//! the other connections of the room; the Model is therefore the one place that merges edits.
//!
//! Persistence. The room writes its text back to the working copy a moment after the last edit,
//! when the last connection leaves, and on demand before a build or snapshot. The write is a
//! compare-and-swap on `project_file.version` ([`super::file::store_live`]); when another writer
//! changed the file first (a restore, a save through the JSON endpoint), the stored content wins
//! and the room turns its text into it with a minimal edit that every client receives. The CRDT
//! state itself is kept in `<live root>/<file id>.ystate`, so after a restart a reconnecting
//! client still shares the document's history and its edits merge instead of duplicating text.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio_util::sync::CancellationToken;
use yrs::sync::{Awareness, Message, MessageReader, SyncMessage};
use yrs::updates::decoder::{Decode, DecoderV1};
use yrs::updates::encoder::{Encode, Encoder, EncoderV1};
use yrs::{
    ClientID, Doc, GetString, OffsetKind, Options, ReadTxn, StateVector, Text, Transact, Update,
};

use super::objects::ObjectStore;
use super::{Clock, ModelError, ModelResult};

/// Name of the shared text type inside each document; the browser binds the same name.
pub const TEXT_NAME: &str = "content";
/// Wait after the last edit before the room writes its text back.
pub const DEFAULT_FLUSH_DELAY: Duration = Duration::from_millis(800);
const BROADCAST_CAPACITY: usize = 1024;

/// A message for the connections of a room; `from` is the connection that caused it.
#[derive(Clone, Debug)]
pub struct Outbound {
    /// The originating connection; 0 for messages the room itself produced.
    pub from: u64,
    /// Encoded y-websocket messages.
    pub bytes: Arc<[u8]>,
}

struct Connection {
    account_id: i64,
    /// Awareness client ids announced on this connection, cleared when it leaves.
    clients: HashSet<ClientID>,
    cancel: CancellationToken,
}

struct RoomState {
    awareness: Awareness,
    persisted_version: i64,
    persisted_sha256: String,
    dirty: bool,
    closed: bool,
    connections: HashMap<u64, Connection>,
}

/// The live room of one file.
pub struct Room {
    project_id: i64,
    file_id: i64,
    state: AsyncMutex<RoomState>,
    tx: broadcast::Sender<Outbound>,
    next_connection: AtomicU64,
    edited: Notify,
}

struct HubInner {
    db: sea_orm::DatabaseConnection,
    objects: ObjectStore,
    clock: Arc<dyn Clock>,
    root: PathBuf,
    flush_delay: Duration,
    rooms: Mutex<HashMap<i64, Arc<Room>>>,
    /// Serializes opening rooms so one file never gets two.
    opening: AsyncMutex<()>,
}

/// All live rooms of the process.
#[derive(Clone)]
pub struct LiveHub {
    inner: Arc<HubInner>,
}

impl std::fmt::Debug for LiveHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveHub")
            .field("root", &self.inner.root)
            .finish_non_exhaustive()
    }
}

/// One browser connection to a room.
pub struct Session {
    room: Arc<Room>,
    hub: LiveHub,
    /// This connection's id inside the room.
    pub id: u64,
    /// Messages from the room; skip the ones whose `from` is [`Session::id`].
    pub rx: broadcast::Receiver<Outbound>,
    /// Cancelled when the connection must end (file deleted, member removed).
    pub cancel: CancellationToken,
    /// The opening messages to send: the room's state vector and the current awareness.
    pub greeting: Vec<u8>,
}

fn new_doc() -> Doc {
    Doc::with_options(Options {
        // Browser Yjs counts UTF-16 code units; the room's own edits must count the same way.
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    })
}

fn text_of(doc: &Doc) -> String {
    let text = doc.get_or_insert_text(TEXT_NAME);
    text.get_string(&doc.transact())
}

fn protocol(error: impl std::fmt::Display) -> ModelError {
    ModelError::invalid(format!("live protocol: {error}"))
}

/// Edits `doc` so its text becomes `target`, touching only the differing middle part, and returns
/// the resulting update (empty when nothing changed). Offsets are UTF-16 code units and never split
/// a surrogate pair.
pub fn replace_text(doc: &Doc, target: &str) -> Vec<u8> {
    let text = doc.get_or_insert_text(TEXT_NAME);
    let mut txn = doc.transact_mut();
    let current: Vec<u16> = text.get_string(&txn).encode_utf16().collect();
    let wanted: Vec<u16> = target.encode_utf16().collect();
    if current == wanted {
        return Vec::new();
    }
    let mut prefix = current
        .iter()
        .zip(&wanted)
        .take_while(|(a, b)| a == b)
        .count();
    if prefix > 0 && (0xD800..0xDC00).contains(&current[prefix - 1]) {
        prefix -= 1;
    }
    let max_suffix = current.len().min(wanted.len()) - prefix;
    let mut suffix = current
        .iter()
        .rev()
        .zip(wanted.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    if suffix > 0 && (0xDC00..0xE000).contains(&current[current.len() - suffix]) {
        suffix -= 1;
    }
    let removed = current.len() - prefix - suffix;
    let inserted = String::from_utf16_lossy(&wanted[prefix..wanted.len() - suffix]);
    let at = u32::try_from(prefix).unwrap_or(u32::MAX);
    if removed > 0 {
        text.remove_range(&mut txn, at, u32::try_from(removed).unwrap_or(u32::MAX));
    }
    if !inserted.is_empty() {
        text.insert(&mut txn, at, &inserted);
    }
    txn.encode_update_v1()
}

fn encode(messages: &[Message]) -> Vec<u8> {
    let mut encoder = EncoderV1::new();
    for message in messages {
        message.encode(&mut encoder);
    }
    encoder.to_vec()
}

impl LiveHub {
    /// A hub writing CRDT state under `root`.
    #[must_use]
    pub fn new(
        db: sea_orm::DatabaseConnection,
        objects: ObjectStore,
        clock: Arc<dyn Clock>,
        root: impl Into<PathBuf>,
    ) -> Self {
        Self::with_flush_delay(db, objects, clock, root, DEFAULT_FLUSH_DELAY)
    }

    /// Like [`Self::new`] with an explicit write-back delay (tests use a short one).
    #[must_use]
    pub fn with_flush_delay(
        db: sea_orm::DatabaseConnection,
        objects: ObjectStore,
        clock: Arc<dyn Clock>,
        root: impl Into<PathBuf>,
        flush_delay: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(HubInner {
                db,
                objects,
                clock,
                root: root.into(),
                flush_delay,
                rooms: Mutex::new(HashMap::new()),
                opening: AsyncMutex::new(()),
            }),
        }
    }

    fn rooms(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Arc<Room>>> {
        self.inner
            .rooms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state_path(&self, file_id: i64) -> PathBuf {
        self.inner.root.join(format!("{file_id}.ystate"))
    }

    /// Open rooms of a project.
    fn project_rooms(&self, project_id: i64) -> Vec<Arc<Room>> {
        self.rooms()
            .values()
            .filter(|r| r.project_id == project_id)
            .cloned()
            .collect()
    }

    /// Number of connections to a file's room (0 when no room is open).
    pub async fn connections(&self, file_id: i64) -> usize {
        let room = self.rooms().get(&file_id).cloned();
        match room {
            Some(room) => room.state.lock().await.connections.len(),
            None => 0,
        }
    }

    async fn write_state(&self, file_id: i64, awareness: &Awareness) -> ModelResult<()> {
        let bytes = awareness
            .doc()
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        tokio::fs::create_dir_all(&self.inner.root).await?;
        let path = self.state_path(file_id);
        let temp = path.with_extension(format!(
            "ystate.tmp-{}",
            aster_forge_utils::id::new_short_token()
        ));
        tokio::fs::write(&temp, bytes).await?;
        tokio::fs::rename(&temp, &path).await?;
        Ok(())
    }

    async fn open(&self, project_id: i64, file_id: i64) -> ModelResult<Arc<Room>> {
        if let Some(room) = self.rooms().get(&file_id).cloned() {
            return Ok(room);
        }
        let _guard = self.inner.opening.lock().await;
        if let Some(room) = self.rooms().get(&file_id).cloned() {
            return Ok(room);
        }
        let row = super::file::get(&self.inner.db, project_id, file_id).await?;
        let content = super::file::read(&self.inner.objects, &row).await?;
        let doc = new_doc();
        match tokio::fs::read(self.state_path(file_id)).await {
            Ok(bytes) => {
                let update = Update::decode_v1(&bytes).map_err(protocol)?;
                doc.transact_mut().apply_update(update).map_err(protocol)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // The working copy is the truth: bring the saved history up to it if it moved meanwhile.
        replace_text(&doc, &content);
        let awareness = Awareness::new(doc);
        self.write_state(file_id, &awareness).await?;
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let room = Arc::new(Room {
            project_id,
            file_id,
            state: AsyncMutex::new(RoomState {
                awareness,
                persisted_version: row.version,
                persisted_sha256: row.sha256,
                dirty: false,
                closed: false,
                connections: HashMap::new(),
            }),
            tx,
            next_connection: AtomicU64::new(1),
            edited: Notify::new(),
        });
        self.rooms().insert(file_id, room.clone());
        tokio::spawn(self.clone().write_back_loop(room.clone()));
        Ok(room)
    }

    /// Writes edits back a short while after they stop, until the room closes.
    async fn write_back_loop(self, room: Arc<Room>) {
        loop {
            room.edited.notified().await;
            if room.state.lock().await.closed {
                return;
            }
            tokio::time::sleep(self.inner.flush_delay).await;
            if let Err(error) = self.flush_room(&room).await {
                tracing::warn!(%error, file_id = room.file_id, "could not write live edits back");
            }
        }
    }

    /// Joins the room of `file_id` as `account_id`. The caller has checked membership.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::NotFound`] for an unknown file, or a storage error.
    pub async fn join(
        &self,
        project_id: i64,
        file_id: i64,
        account_id: i64,
    ) -> ModelResult<Session> {
        let room = self.open(project_id, file_id).await?;
        let mut state = room.state.lock().await;
        if state.closed {
            return Err(ModelError::NotFound("file"));
        }
        let id = room.next_connection.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        state.connections.insert(
            id,
            Connection {
                account_id,
                clients: HashSet::new(),
                cancel: cancel.clone(),
            },
        );
        let state_vector = state.awareness.doc().transact().state_vector();
        let mut messages = vec![Message::Sync(SyncMessage::SyncStep1(state_vector))];
        if let Ok(update) = state.awareness.update()
            && !update.clients.is_empty()
        {
            messages.push(Message::Awareness(update));
        }
        let rx = room.tx.subscribe();
        drop(state);
        Ok(Session {
            room,
            hub: self.clone(),
            id,
            rx,
            cancel,
            greeting: encode(&messages),
        })
    }

    async fn flush_room(&self, room: &Room) -> ModelResult<()> {
        let mut state = room.state.lock().await;
        self.flush_locked(room, &mut state).await
    }

    async fn flush_locked(&self, room: &Room, state: &mut RoomState) -> ModelResult<()> {
        if !state.dirty {
            return Ok(());
        }
        let text = text_of(state.awareness.doc());
        if text.len() > super::file::MAX_FILE_BYTES {
            tracing::warn!(
                file_id = room.file_id,
                bytes = text.len(),
                "live text exceeds the file size limit; not written back"
            );
            return Ok(());
        }
        let sha256 = self.inner.objects.put_text(&text).await?;
        if sha256 != state.persisted_sha256 {
            match super::file::store_live(
                &self.inner.db,
                room.project_id,
                room.file_id,
                state.persisted_version,
                &sha256,
                self.inner.clock.as_ref(),
            )
            .await?
            {
                Some(version) => {
                    state.persisted_version = version;
                    state.persisted_sha256 = sha256;
                }
                None => self.adopt_locked(room, state).await?,
            }
        }
        state.dirty = false;
        self.write_state(room.file_id, &state.awareness).await
    }

    /// Makes the room's text equal the stored working copy and tells every client.
    async fn adopt_locked(&self, room: &Room, state: &mut RoomState) -> ModelResult<()> {
        let row = super::file::get(&self.inner.db, room.project_id, room.file_id).await?;
        let content = super::file::read(&self.inner.objects, &row).await?;
        let update = replace_text(state.awareness.doc(), &content);
        state.persisted_version = row.version;
        state.persisted_sha256 = row.sha256;
        state.dirty = false;
        if !update.is_empty() {
            let bytes = encode(&[Message::Sync(SyncMessage::Update(update))]);
            let _ = room.tx.send(Outbound {
                from: 0,
                bytes: bytes.into(),
            });
        }
        self.write_state(room.file_id, &state.awareness).await
    }

    /// Writes pending edits of every open room of a project, so a build or snapshot sees them.
    ///
    /// # Errors
    ///
    /// Returns a database or storage error.
    pub async fn flush_project(&self, project_id: i64) -> ModelResult<()> {
        for room in self.project_rooms(project_id) {
            self.flush_room(&room).await?;
        }
        Ok(())
    }

    /// After another writer changed files of a project (restore, JSON save), open rooms adopt
    /// the stored content.
    ///
    /// # Errors
    ///
    /// Returns a database or storage error.
    pub async fn refresh_project(&self, project_id: i64) -> ModelResult<()> {
        for room in self.project_rooms(project_id) {
            let mut state = room.state.lock().await;
            let row = super::file::get(&self.inner.db, room.project_id, room.file_id).await;
            match row {
                Ok(row) if row.version != state.persisted_version => {
                    self.adopt_locked(&room, &mut state).await?;
                }
                Ok(_) => {}
                Err(ModelError::NotFound(_)) => {
                    drop(state);
                    self.close_file(room.file_id).await;
                }
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }

    /// Ends every connection to a file and forgets its live state (the file was deleted).
    pub async fn close_file(&self, file_id: i64) {
        let room = self.rooms().remove(&file_id);
        if let Some(room) = room {
            let mut state = room.state.lock().await;
            state.closed = true;
            for connection in state.connections.values() {
                connection.cancel.cancel();
            }
            room.edited.notify_one();
        }
        let _ = tokio::fs::remove_file(self.state_path(file_id)).await;
    }

    /// Ends every connection to the files of a deleted project.
    pub async fn close_project(&self, project_id: i64, file_ids: &[i64]) {
        for room in self.project_rooms(project_id) {
            self.close_file(room.file_id).await;
        }
        for file_id in file_ids {
            let _ = tokio::fs::remove_file(self.state_path(*file_id)).await;
        }
    }

    /// Ends the connections of an account that lost access to a project.
    pub async fn kick(&self, project_id: i64, account_id: i64) {
        for room in self.project_rooms(project_id) {
            let state = room.state.lock().await;
            for connection in state.connections.values() {
                if connection.account_id == account_id {
                    connection.cancel.cancel();
                }
            }
        }
    }

    /// Removes saved CRDT state of files that no longer exist.
    ///
    /// # Errors
    ///
    /// Returns a storage error.
    pub async fn remove_orphaned_state(&self, existing: &HashSet<i64>) -> ModelResult<usize> {
        let mut entries = match tokio::fs::read_dir(&self.inner.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let mut removed = 0;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name
                .strip_suffix(".ystate")
                .and_then(|s| s.parse::<i64>().ok())
            else {
                continue;
            };
            if !existing.contains(&id) && !self.rooms().contains_key(&id) {
                tokio::fs::remove_file(entry.path()).await?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

impl Session {
    /// The room's current text.
    pub async fn text(&self) -> String {
        text_of(self.room.state.lock().await.awareness.doc())
    }

    /// Handles one binary message from the browser. Returns the reply for this connection
    /// (possibly empty); document updates and awareness changes go to the other connections.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::Invalid`] for a malformed message; the connection should close.
    pub async fn receive(&self, data: &[u8]) -> ModelResult<Vec<u8>> {
        let mut state = self.room.state.lock().await;
        if state.closed {
            return Err(ModelError::NotFound("file"));
        }
        let mut decoder = DecoderV1::from(data);
        let mut replies = Vec::new();
        let mut relay = Vec::new();
        let mut edited = false;
        for message in MessageReader::new(&mut decoder) {
            match message.map_err(protocol)? {
                Message::Sync(SyncMessage::SyncStep1(state_vector)) => {
                    let update = state
                        .awareness
                        .doc()
                        .transact()
                        .encode_state_as_update_v1(&state_vector);
                    replies.push(Message::Sync(SyncMessage::SyncStep2(update)));
                }
                Message::Sync(SyncMessage::SyncStep2(bytes) | SyncMessage::Update(bytes)) => {
                    let update = Update::decode_v1(&bytes).map_err(protocol)?;
                    state
                        .awareness
                        .doc()
                        .transact_mut()
                        .apply_update(update)
                        .map_err(protocol)?;
                    relay.push(Message::Sync(SyncMessage::Update(bytes)));
                    edited = true;
                }
                Message::Awareness(update) => {
                    let clients: Vec<ClientID> = update.clients.keys().copied().collect();
                    state
                        .awareness
                        .apply_update(update.clone())
                        .map_err(protocol)?;
                    if let Some(connection) = state.connections.get_mut(&self.id) {
                        connection.clients.extend(clients);
                    }
                    relay.push(Message::Awareness(update));
                }
                Message::AwarenessQuery => {
                    if let Ok(update) = state.awareness.update() {
                        replies.push(Message::Awareness(update));
                    }
                }
                Message::Auth(_) | Message::Custom(..) => {}
            }
        }
        if edited {
            state.dirty = true;
            self.room.edited.notify_one();
        }
        if !relay.is_empty() {
            let _ = self.room.tx.send(Outbound {
                from: self.id,
                bytes: encode(&relay).into(),
            });
        }
        Ok(encode(&replies))
    }

    /// Leaves the room: clears this connection's cursors for everyone, and when it was the last
    /// connection, writes pending edits back and closes the room.
    pub async fn leave(self) {
        let mut state = self.room.state.lock().await;
        if let Some(connection) = state.connections.remove(&self.id) {
            let clients: Vec<ClientID> = connection.clients.into_iter().collect();
            for client in &clients {
                state.awareness.remove_state(*client);
            }
            if let Ok(update) = state.awareness.update_with_clients(clients.iter().copied())
                && !update.clients.is_empty()
            {
                let _ = self.room.tx.send(Outbound {
                    from: self.id,
                    bytes: encode(&[Message::Awareness(update)]).into(),
                });
            }
        }
        if state.connections.is_empty() && !state.closed {
            if let Err(error) = self.hub.flush_locked(&self.room, &mut state).await {
                tracing::warn!(%error, file_id = self.room.file_id, "could not write live edits back");
                return;
            }
            state.closed = true;
            self.room.edited.notify_one();
            drop(state);
            let mut rooms = self.hub.rooms();
            if rooms
                .get(&self.room.file_id)
                .is_some_and(|r| Arc::ptr_eq(r, &self.room))
            {
                rooms.remove(&self.room.file_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with(text: &str) -> Doc {
        let doc = new_doc();
        replace_text(&doc, text);
        doc
    }

    #[test]
    fn replace_text_edits_only_the_changed_middle() {
        let doc = doc_with("\\section{Intro}\nHello world\n");
        let update = replace_text(&doc, "\\section{Intro}\nHello brave world\n");
        assert!(!update.is_empty());
        assert_eq!(text_of(&doc), "\\section{Intro}\nHello brave world\n");
        assert!(replace_text(&doc, "\\section{Intro}\nHello brave world\n").is_empty());
        replace_text(&doc, "");
        assert_eq!(text_of(&doc), "");
    }

    #[test]
    fn replace_text_never_splits_a_surrogate_pair() {
        let doc = doc_with("a😀b");
        replace_text(&doc, "a😃b");
        assert_eq!(text_of(&doc), "a😃b");
        replace_text(&doc, "中文😃");
        assert_eq!(text_of(&doc), "中文😃");
    }

    #[test]
    fn a_remote_document_converges_through_updates() {
        let server = doc_with("one two");
        let client = new_doc();
        let update = server
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        client
            .transact_mut()
            .apply_update(Update::decode_v1(&update).unwrap())
            .unwrap();
        let edit = replace_text(&client, "one and two");
        server
            .transact_mut()
            .apply_update(Update::decode_v1(&edit).unwrap())
            .unwrap();
        assert_eq!(text_of(&server), "one and two");
    }
}
