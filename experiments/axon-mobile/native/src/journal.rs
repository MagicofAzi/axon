//! One bounded file per synthetic peer. A receiver never reads its sender's store.
use super::{
    peer_chat::{Admission, Inbox, Outbox, Status, ID_LIMIT},
    secret, Failure, Zeroizing, IDENTITY_SECRET_KEY_LEN, LIMIT,
};
use personal_rns::{
    crypto::sha256,
    identity::{in_memory::InMemoryNodeIdentity, IdentityHash, IdentitySigner},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(crate) const SNAPSHOT_CAP: usize = 3 + 2 * ID_LIMIT as usize * (5 + LIMIT);
const MAGIC: &[u8; 8] = b"AXONPLB1";
const HEADER: usize = MAGIC.len() + IDENTITY_SECRET_KEY_LEN + 16;
const MAX_FILE: usize = HEADER + 2 + ID_LIMIT as usize * (10 + 2 * LIMIT) + 33;
static OPEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

#[derive(Clone, Default)]
pub(crate) struct State {
    pub inbox: Inbox,
    pub outbox: Outbox,
    // Fixture display ordering only: independent of the PRNS/app message IDs.
    pub order: Vec<u8>,
    // Single-peer conversations record observed order, independent of directional IDs.
    pub timeline: Vec<(u8, u8)>,
}

pub(crate) fn status_code(status: Status) -> u8 {
    match status {
        Status::Pending => 0,
        Status::Unconfirmed => 1,
        Status::Accepted => 2,
    }
}

impl State {
    fn encode(&self, data: &mut Vec<u8>) {
        data.extend([self.order.len() as u8, self.inbox.count() as u8]);
        for (index, &order) in self.order.iter().enumerate() {
            let id = (index + 1) as u8;
            let text = self.outbox.text(id).expect("indexed send");
            data.extend([
                order,
                id,
                status_code(self.outbox.status(id).expect("indexed send")),
                text.len() as u8,
            ]);
            data.extend_from_slice(text);
        }
        for (id, text) in self.inbox.entries() {
            data.extend([id, text.len() as u8]);
            data.extend_from_slice(text);
        }
        if !self.timeline.is_empty() {
            data.push(0xa1);
            for &(side, id) in &self.timeline {
                data.extend([side, id]);
            }
        }
    }

    pub fn ensure_timeline(&mut self) {
        if self.timeline.is_empty() {
            self.timeline
                .extend((1..=self.order.len() as u8).map(|id| (0, id)));
            self.timeline
                .extend(self.inbox.entries().map(|(id, _)| (1, id)));
        }
    }

    fn decode(packet: &[u8]) -> Option<Self> {
        let [sent @ 0..=ID_LIMIT, received @ 0..=ID_LIMIT, tail @ ..] = packet else {
            return None;
        };
        let mut tail = tail;
        let mut state = Self::default();
        for _ in 0..*sent {
            let [order @ 1..=64, id, status @ 0..=2, length, rest @ ..] = tail else {
                return None;
            };
            if state.order.last().is_some_and(|previous| previous >= order) {
                return None;
            }
            let (text, remaining) = rest.split_at_checked(usize::from(*length))?;
            let (actual_id, frame) = state.outbox.queue(std::str::from_utf8(text).ok()?).ok()?;
            if actual_id != *id {
                return None;
            }
            state.order.push(*order);
            match *status {
                0 | 1 => state.outbox.unconfirmed(*id),
                2 => state.outbox.accept(*id, &frame[..2]).ok()?,
                _ => return None,
            }
            tail = remaining;
        }
        for _ in 0..*received {
            let [id, length, rest @ ..] = tail else {
                return None;
            };
            let (text, remaining) = rest.split_at_checked(usize::from(*length))?;
            if !matches!(state.inbox.restore(*id, text).ok()?, Admission::Added(_)) {
                return None;
            }
            tail = remaining;
        }
        if !tail.is_empty() {
            let [0xa1, records @ ..] = tail else {
                return None;
            };
            if records.len() != 2 * (usize::from(*sent) + usize::from(*received)) {
                return None;
            }
            for pair in records.chunks_exact(2) {
                let (side, id) = (pair[0], pair[1]);
                let exists = match side {
                    0 => state.outbox.text(id).is_some(),
                    1 => state.inbox.text(id).is_some(),
                    _ => false,
                };
                if !exists || state.timeline.contains(&(side, id)) {
                    return None;
                }
                state.timeline.push((side, id));
            }
        }
        Some(state)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CommitPoint {
    PartialWrite,
    SyncedBeforeRename,
    Renamed,
}

struct FileSlot {
    dir: PathBuf,
    _lock: File,
}
impl FileSlot {
    fn claim(dir: &Path) -> Result<Self, Failure> {
        let dir = dir.canonicalize().map_err(|_| Failure::Storage)?;
        if !dir.is_dir() {
            return Err(Failure::Storage);
        }
        {
            let open = OPEN.lock().map_err(|_| Failure::Storage)?;
            if open.contains(&dir) {
                return Err(Failure::Storage);
            }
        }
        let lock_path = dir.join("session.lock");
        match fs::symlink_metadata(&lock_path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(m) if m.is_file() => {}
            _ => return Err(Failure::Storage),
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|_| Failure::Storage)?;
        lock.try_lock().map_err(|_| Failure::Storage)?;
        let mut open = OPEN.lock().map_err(|_| Failure::Storage)?;
        if open.contains(&dir) {
            return Err(Failure::Storage);
        }
        open.push(dir.clone());
        Ok(Self { dir, _lock: lock })
    }

    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        let path = self.dir.join("session.axon");
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(m) if m.is_file() => {}
            _ => return Err(Failure::Storage),
        }
        let mut data = Zeroizing::new(Vec::new());
        File::open(path)
            .map_err(|_| Failure::Storage)?
            .take((MAX_FILE + 1) as u64)
            .read_to_end(&mut data)
            .map_err(|_| Failure::Storage)?;
        if data.len() > MAX_FILE {
            return Err(Failure::Storage);
        }
        Ok(Some(data))
    }

    fn replace(
        &self,
        bytes: &[u8],
        mut hook: impl FnMut(CommitPoint) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let next = self.dir.join("session.next");
        match fs::symlink_metadata(&next) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(m) if m.is_file() => {}
            _ => return Err(Failure::Storage),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&next)
            .map_err(|_| Failure::Storage)?;
        let (first, rest) = bytes.split_at(bytes.len() / 2);
        file.write_all(first).map_err(|_| Failure::Storage)?;
        hook(CommitPoint::PartialWrite)?;
        file.write_all(rest)
            .and_then(|_| file.sync_all())
            .map_err(|_| Failure::Storage)?;
        drop(file);
        hook(CommitPoint::SyncedBeforeRename)?;
        fs::rename(next, self.dir.join("session.axon")).map_err(|_| Failure::Storage)?;
        hook(CommitPoint::Renamed)
    }
}
impl Drop for FileSlot {
    fn drop(&mut self) {
        if let Ok(mut open) = OPEN.lock() {
            open.retain(|dir| dir != &self.dir);
        }
    }
}

type Key = Zeroizing<[u8; IDENTITY_SECRET_KEY_LEN]>;
pub(crate) struct Journal {
    file: Option<FileSlot>,
    key: Key,
    pin: IdentityHash,
    pub state: State,
}

fn identity(key: &Key) -> IdentityHash {
    InMemoryNodeIdentity::from_secret_key_bytes(key).identity_hash()
}

fn ensure_dir(dir: &Path) -> Result<(), Failure> {
    match fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == ErrorKind::AlreadyExists
                && fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) =>
        {
            Ok(())
        }
        _ => Err(Failure::Storage),
    }
}

impl Journal {
    pub fn open_pair(root: Option<&Path>) -> Result<[Self; 2], Failure> {
        let Some(root) = root else {
            return Self::new_pair(None, None);
        };
        let mut slots = Vec::new();
        for name in ["peer-a", "peer-b"] {
            let dir = root.join(name);
            ensure_dir(&dir)?;
            slots.push(FileSlot::claim(&dir)?);
        }
        let [a, b]: [FileSlot; 2] = slots.try_into().map_err(|_| Failure::Storage)?;
        match (a.read()?, b.read()?) {
            (None, None) => Self::new_pair(Some(a), Some(b)),
            (Some(first), Some(second)) => {
                let a = Self::decode(a, &first)?;
                let b = Self::decode(b, &second)?;
                if a.pin != identity(&b.key) || b.pin != identity(&a.key) || a.pin == b.pin {
                    return Err(Failure::Storage);
                }
                let mut order: Vec<u8> = a
                    .state
                    .order
                    .iter()
                    .chain(&b.state.order)
                    .copied()
                    .collect();
                order.sort_unstable();
                if !order.iter().copied().eq(1..=order.len() as u8) {
                    return Err(Failure::Storage);
                }
                Ok([a, b])
            }
            // Never re-pair or overwrite a partially initialized/missing journal.
            _ => Err(Failure::Storage),
        }
    }

    pub(crate) fn provision_pair(
        dir_a: &Path,
        dir_b: &Path,
    ) -> Result<(IdentityHash, IdentityHash), Failure> {
        ensure_dir(dir_a)?;
        ensure_dir(dir_b)?;
        let canon_a = dir_a.canonicalize().map_err(|_| Failure::Storage)?;
        let canon_b = dir_b.canonicalize().map_err(|_| Failure::Storage)?;
        if canon_a == canon_b {
            return Err(Failure::Storage);
        }
        for canon in [&canon_a, &canon_b] {
            match fs::symlink_metadata(canon.join("session.axon")) {
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                _ => return Err(Failure::Storage),
            }
        }
        let slot_a = FileSlot::claim(&canon_a)?;
        let slot_b = FileSlot::claim(&canon_b)?;
        if slot_a.read()?.is_some() || slot_b.read()?.is_some() {
            return Err(Failure::Storage);
        }
        let [a, b] = Self::new_pair(Some(slot_a), Some(slot_b))?;
        Ok((a.identity_hash(), b.identity_hash()))
    }

    pub(crate) fn open_single(dir: &Path) -> Result<Self, Failure> {
        if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err(Failure::Storage);
        }
        if !fs::symlink_metadata(dir.join("session.axon")).is_ok_and(|m| m.is_file()) {
            return Err(Failure::Storage);
        }
        let slot = FileSlot::claim(dir)?;
        let Some(bytes) = slot.read()? else {
            return Err(Failure::Storage);
        };
        let journal = Self::decode(slot, &bytes)?;
        if journal.identity_hash() == journal.pin {
            return Err(Failure::Storage);
        }
        Ok(journal)
    }

    /// Identity and conversations live in separate slots. No remote key is ever provisioned.
    fn nearby_identity_slot(root: &Path) -> Result<Self, Failure> {
        ensure_dir(root)?;
        let dir = root.join("identity");
        ensure_dir(&dir)?;
        let slot = FileSlot::claim(&dir)?;
        if let Some(bytes) = slot.read()? {
            let result = Self::decode(slot, &bytes)?;
            if result.pin != result.identity_hash()
                || !result.state.order.is_empty()
                || result.state.inbox.count() != 0
            {
                return Err(Failure::Storage);
            }
            return Ok(result);
        }
        let key = secret()?;
        let result = Self {
            pin: identity(&key),
            file: Some(slot),
            key,
            state: State::default(),
        };
        result.save(&result.state, |_| Ok(()))?;
        Ok(result)
    }

    pub(crate) fn nearby_identity(root: &Path) -> Result<IdentityHash, Failure> {
        Ok(Self::nearby_identity_slot(root)?.identity_hash())
    }

    pub(crate) fn nearby_peer(root: &Path, pin: IdentityHash) -> Result<Self, Failure> {
        let own = Self::nearby_identity_slot(root)?;
        if own.identity_hash() == pin {
            return Err(Failure::Invalid);
        }
        let key = own.key();
        drop(own);
        let folder = root.join(crate::peer_node::hex_encode(pin.as_bytes()));
        ensure_dir(&folder)?;
        let slot = FileSlot::claim(&folder)?;
        if let Some(bytes) = slot.read()? {
            let result = Self::decode(slot, &bytes)?;
            if result.pin != pin || result.key.as_slice() != key.as_slice() {
                return Err(Failure::Storage);
            }
            return Ok(result);
        }
        let result = Self {
            file: Some(slot),
            key,
            pin,
            state: State::default(),
        };
        result.save(&result.state, |_| Ok(()))?;
        Ok(result)
    }

    fn new_pair(a: Option<FileSlot>, b: Option<FileSlot>) -> Result<[Self; 2], Failure> {
        let ka = secret()?;
        let kb = secret()?;
        let pin_a = identity(&kb);
        let pin_b = identity(&ka);
        if pin_a == pin_b {
            return Err(Failure::Storage);
        }
        let a = Self {
            file: a,
            key: ka,
            pin: pin_a,
            state: State::default(),
        };
        let b = Self {
            file: b,
            key: kb,
            pin: pin_b,
            state: State::default(),
        };
        a.save(&a.state, |_| Ok(()))?;
        b.save(&b.state, |_| Ok(()))?;
        Ok([a, b])
    }

    fn decode(file: FileSlot, bytes: &[u8]) -> Result<Self, Failure> {
        let (body, check) = bytes
            .split_at_checked(bytes.len().saturating_sub(32))
            .ok_or(Failure::Storage)?;
        if !body.starts_with(MAGIC) || body.len() < HEADER || sha256(body).as_slice() != check {
            return Err(Failure::Storage);
        }
        let (key, pin) = body[MAGIC.len()..HEADER].split_at(IDENTITY_SECRET_KEY_LEN);
        Ok(Self {
            file: Some(file),
            key: Zeroizing::new(key.try_into().map_err(|_| Failure::Storage)?),
            pin: IdentityHash::new(pin.try_into().map_err(|_| Failure::Storage)?),
            state: State::decode(&body[HEADER..]).ok_or(Failure::Storage)?,
        })
    }

    pub(crate) fn key(&self) -> Key {
        self.key.clone()
    }
    pub(crate) fn identity_hash(&self) -> IdentityHash {
        identity(&self.key)
    }
    pub(crate) fn pin(&self) -> IdentityHash {
        self.pin
    }

    pub fn transact<T>(
        &mut self,
        action: impl FnOnce(&mut State) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        self.transact_at(action, |_| Ok(()))
    }

    pub(crate) fn transact_at<T>(
        &mut self,
        action: impl FnOnce(&mut State) -> Result<T, Failure>,
        hook: impl FnMut(CommitPoint) -> Result<(), Failure>,
    ) -> Result<T, Failure> {
        let mut next = self.state.clone();
        let value = action(&mut next)?;
        self.save(&next, hook)?;
        self.state = next;
        Ok(value)
    }

    fn save(
        &self,
        state: &State,
        hook: impl FnMut(CommitPoint) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        if let Some(file) = &self.file {
            let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_FILE));
            bytes.extend(MAGIC);
            bytes.extend_from_slice(self.key.as_slice());
            bytes.extend(self.pin.as_bytes());
            state.encode(&mut bytes);
            let check = sha256(&bytes);
            bytes.extend(check);
            file.replace(&bytes, hook)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn test_dir(label: &str) -> PathBuf {
    let root = std::env::var_os("AXON_TEST_JOURNAL_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = root.join(format!("axon-{label}-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_timeline_accepts_legacy_but_rejects_invalid_extension() {
        let mut state = State::default();
        state.outbox.queue("outgoing").unwrap();
        state.order.push(1);
        state.inbox.restore(1, b"incoming").unwrap();
        let mut legacy = Vec::new();
        state.encode(&mut legacy);
        let mut reopened = State::decode(&legacy).unwrap();
        assert!(reopened.timeline.is_empty());
        reopened.ensure_timeline();
        assert_eq!(reopened.timeline, [(0, 1), (1, 1)]);

        // The same numeric message ID is valid in each direction.
        let mut mixed = legacy.clone();
        mixed.extend([0xa1, 1, 1, 0, 1]);
        assert_eq!(State::decode(&mixed).unwrap().timeline, [(1, 1), (0, 1)]);
        for invalid in [
            &[0xa1, 1, 1][..],   // missing row
            &[0xa1, 1, 1, 1, 1], // duplicate row
            &[0xa1, 1, 1, 0, 2], // unknown ID
            &[0xa1, 1, 1, 2, 1], // unknown direction
            &[0xa2, 1, 1, 0, 1], // unknown extension
        ] {
            let mut bytes = legacy.clone();
            bytes.extend_from_slice(invalid);
            assert!(State::decode(&bytes).is_none());
        }
    }

    fn interrupt(at: CommitPoint) -> impl FnMut(CommitPoint) -> Result<(), Failure> {
        move |point| {
            if point == at {
                Err(Failure::Storage)
            } else {
                Ok(())
            }
        }
    }

    fn stage_message(sender: &mut Journal) -> (u8, Vec<u8>) {
        sender
            .transact(|state| {
                let row = state.outbox.queue("fixture").unwrap();
                state.order.push(1);
                Ok(row)
            })
            .unwrap()
    }

    #[test]
    fn receiver_commit_matrix_isolated_from_sender() {
        for boundary in [
            CommitPoint::PartialWrite,
            CommitPoint::SyncedBeforeRename,
            CommitPoint::Renamed,
        ] {
            let dir = test_dir("receiver-commit");
            let [mut a, mut b] = Journal::open_pair(Some(&dir)).unwrap();
            let (_, frame) = stage_message(&mut a);
            let a_path = dir.join("peer-a/session.axon");
            let a_bytes = fs::read(&a_path).unwrap();
            let b_path = dir.join("peer-b/session.axon");
            let old_b = fs::read(&b_path).unwrap();
            assert_eq!(
                b.transact_at(
                    |state| Ok(state.inbox.admit(&frame).unwrap()),
                    interrupt(boundary)
                ),
                Err(Failure::Storage)
            );
            assert_eq!(fs::read(&a_path).unwrap(), a_bytes);
            let committed = boundary == CommitPoint::Renamed;
            assert_eq!(fs::read(&b_path).unwrap() != old_b, committed);
            drop((a, b));
            let [a, mut b] = Journal::open_pair(Some(&dir)).unwrap();
            assert_eq!(a.state.outbox.status(1), Some(Status::Unconfirmed));
            assert_eq!(b.state.inbox.count(), usize::from(committed));
            let admission = b
                .transact(|state| Ok(state.inbox.admit(&frame).unwrap()))
                .unwrap();
            assert_eq!(matches!(admission, Admission::Duplicate(_)), committed);
            assert_eq!(b.state.inbox.count(), 1);
            assert_eq!(fs::read(&a_path).unwrap(), a_bytes);
        }
    }

    #[test]
    fn sender_receipt_commit_matrix_isolated_from_receiver() {
        for boundary in [
            CommitPoint::PartialWrite,
            CommitPoint::SyncedBeforeRename,
            CommitPoint::Renamed,
        ] {
            let dir = test_dir("sender-commit");
            let [mut a, mut b] = Journal::open_pair(Some(&dir)).unwrap();
            let (_, frame) = stage_message(&mut a);
            let Admission::Added(receipt) = b
                .transact(|state| Ok(state.inbox.admit(&frame).unwrap()))
                .unwrap()
            else {
                panic!("new row")
            };
            let b_path = dir.join("peer-b/session.axon");
            let b_bytes = fs::read(&b_path).unwrap();
            assert_eq!(
                a.transact_at(
                    |state| {
                        state.outbox.accept(1, &receipt).unwrap();
                        Ok(())
                    },
                    interrupt(boundary)
                ),
                Err(Failure::Storage)
            );
            drop((a, b));
            let [a, b] = Journal::open_pair(Some(&dir)).unwrap();
            assert_eq!(b.state.inbox.count(), 1);
            assert_eq!(fs::read(&b_path).unwrap(), b_bytes);
            assert_eq!(
                a.state.outbox.status(1),
                Some(if boundary == CommitPoint::Renamed {
                    Status::Accepted
                } else {
                    Status::Unconfirmed
                })
            );
        }
    }

    #[test]
    fn invalid_missing_or_mismatched_peer_journals_fail_closed() {
        let dir = test_dir("invalid-pair");
        let pair = Journal::open_pair(Some(&dir)).unwrap();
        assert!(matches!(
            Journal::open_pair(Some(&dir)),
            Err(Failure::Storage)
        ));
        drop(pair);
        let other = test_dir("different-pair");
        drop(Journal::open_pair(Some(&other)).unwrap());
        let a_path = dir.join("peer-a/session.axon");
        let b_path = dir.join("peer-b/session.axon");
        let a_bytes = fs::read(&a_path).unwrap();
        let b_saved = dir.join("unavailable.axon");
        fs::rename(&b_path, &b_saved).unwrap();
        assert!(matches!(
            Journal::open_pair(Some(&dir)),
            Err(Failure::Storage)
        ));
        assert!(!b_path.exists());
        fs::copy(other.join("peer-b/session.axon"), &b_path).unwrap();
        let alien = fs::read(&b_path).unwrap();
        assert!(matches!(
            Journal::open_pair(Some(&dir)),
            Err(Failure::Storage)
        ));
        assert_eq!(fs::read(&b_path).unwrap(), alien);
        fs::write(&b_path, b"corrupt").unwrap();
        assert!(matches!(
            Journal::open_pair(Some(&dir)),
            Err(Failure::Storage)
        ));
        assert_eq!(fs::read(&b_path).unwrap(), b"corrupt");
        assert_eq!(fs::read(&a_path).unwrap(), a_bytes);
    }

    #[test]
    fn provision_pair_and_open_single_isolate_each_peer_and_reject_double_open() {
        let dir = test_dir("single-peer");
        let dir_a = dir.join("peer-a");
        let dir_b = dir.join("peer-b");

        let (id_a, id_b) = Journal::provision_pair(&dir_a, &dir_b).unwrap();
        assert_ne!(id_a, id_b);
        assert!(matches!(
            Journal::provision_pair(&dir_a, &dir_b),
            Err(Failure::Storage)
        ));
        assert!(matches!(
            Journal::provision_pair(&dir.join("same"), &dir.join("same")),
            Err(Failure::Storage)
        ));

        let missing = dir.join("missing");
        fs::create_dir(&missing).unwrap();
        assert!(matches!(
            Journal::open_single(&missing),
            Err(Failure::Storage)
        ));
        assert!(!missing.join("session.lock").exists());

        let mut a = Journal::open_single(&dir_a).unwrap();
        assert_eq!(a.identity_hash(), id_a);
        assert_eq!(a.pin(), id_b);
        assert!(matches!(
            Journal::open_single(&dir_a),
            Err(Failure::Storage)
        ));

        let b = Journal::open_single(&dir_b).unwrap();
        assert_eq!(b.identity_hash(), id_b);
        assert_eq!(b.pin(), id_a);
        assert!(matches!(
            Journal::open_single(&dir_b),
            Err(Failure::Storage)
        ));

        let (id, _) = a
            .transact(|state| {
                let row = state.outbox.queue("single peer").unwrap();
                state.order.push(row.0);
                Ok(row)
            })
            .unwrap();
        assert_eq!(id, 1);
        drop(a);
        drop(b);

        let a_reopened = Journal::open_single(&dir_a).unwrap();
        assert_eq!(a_reopened.state.outbox.status(1), Some(Status::Unconfirmed));
        assert_eq!(
            a_reopened.state.outbox.text(1),
            Some(b"single peer".as_slice())
        );
        drop(a_reopened);

        let self_pinned_dir = dir.join("self-pinned");
        fs::create_dir(&self_pinned_dir).unwrap();
        let key = secret().unwrap();
        let self_pin = identity(&key);
        let mut bytes = Vec::new();
        bytes.extend(MAGIC);
        bytes.extend_from_slice(key.as_slice());
        bytes.extend(self_pin.as_bytes());
        State::default().encode(&mut bytes);
        let check = sha256(&bytes);
        bytes.extend(check);
        fs::write(self_pinned_dir.join("session.axon"), &bytes).unwrap();
        assert!(matches!(
            Journal::open_single(&self_pinned_dir),
            Err(Failure::Storage)
        ));

        let corrupt_dir = dir.join("corrupt");
        fs::create_dir(&corrupt_dir).unwrap();
        fs::write(corrupt_dir.join("session.axon"), b"corrupt-single").unwrap();
        assert!(matches!(
            Journal::open_single(&corrupt_dir),
            Err(Failure::Storage)
        ));
        assert_eq!(
            fs::read(corrupt_dir.join("session.axon")).unwrap(),
            b"corrupt-single"
        );
    }
}

#[cfg(test)]
#[path = "receipt_model.rs"]
mod receipt_model;
