//! Private Axon lab framing and in-memory application receipts, independent of PRNS.
//! Create one Inbox/Outbox pair per pinned peer and conversation lifetime, not per link.

use std::collections::BTreeMap;

const VERSION: u8 = 1;
pub const FRAME_LIMIT: usize = crate::LIMIT + 2;
pub(crate) const ID_LIMIT: u8 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidFrame,
    Full,
    Conflict,
    UnexpectedReceipt,
    NotRetryable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Unconfirmed,
    Accepted,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Admission {
    Added([u8; 2]),
    Duplicate([u8; 2]),
}

fn parse_header(frame: &[u8]) -> Result<(u8, &[u8]), Error> {
    match frame {
        [VERSION, id @ 1..=ID_LIMIT, body @ ..] => Ok((*id, body)),
        _ => Err(Error::InvalidFrame),
    }
}

#[derive(Clone, Default)]
pub struct Inbox {
    rows: BTreeMap<u8, Box<[u8]>>,
}

impl Inbox {
    /// A duplicate may be acknowledged again, but never creates a second inbox row.
    pub fn admit(&mut self, frame: &[u8]) -> Result<Admission, Error> {
        let (id, body) = parse_header(frame)?;
        if !crate::valid_text(body) {
            return Err(Error::InvalidFrame);
        }
        let receipt = [VERSION, id];
        if let Some(previous) = self.rows.get(&id) {
            return if previous.as_ref() == body {
                Ok(Admission::Duplicate(receipt))
            } else {
                Err(Error::Conflict)
            };
        }
        self.rows.insert(id, body.into());
        Ok(Admission::Added(receipt))
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (u8, &[u8])> {
        self.rows.iter().map(|(&id, text)| (id, text.as_ref()))
    }

    pub(crate) fn restore(&mut self, id: u8, text: &[u8]) -> Result<Admission, Error> {
        let mut frame = Vec::with_capacity(2 + text.len());
        frame.extend([VERSION, id]);
        frame.extend(text);
        self.admit(&frame)
    }

    pub fn count(&self) -> usize {
        self.rows.len()
    }

    pub fn text(&self, id: u8) -> Option<&[u8]> {
        self.rows.get(&id).map(AsRef::as_ref)
    }
}

#[derive(Clone, Default)]
pub struct Outbox {
    rows: Vec<(Vec<u8>, Status)>,
}

impl Outbox {
    pub fn queue(&mut self, text: &str) -> Result<(u8, Vec<u8>), Error> {
        if !crate::valid_text(text.as_bytes()) {
            return Err(Error::InvalidFrame);
        }
        if self.rows.len() == usize::from(ID_LIMIT) {
            return Err(Error::Full);
        }
        let id = (self.rows.len() + 1) as u8;
        let mut frame = Vec::with_capacity(text.len() + 2);
        frame.extend_from_slice(&[VERSION, id]);
        frame.extend_from_slice(text.as_bytes());
        self.rows.push((frame.clone(), Status::Pending));
        Ok((id, frame))
    }

    pub(crate) fn text(&self, id: u8) -> Option<&[u8]> {
        self.rows
            .get(usize::from(id.checked_sub(1)?))
            .map(|row| &row.0[2..])
    }

    pub fn status(&self, id: u8) -> Option<Status> {
        self.rows
            .get(usize::from(id.checked_sub(1)?))
            .map(|row| row.1)
    }

    pub fn unconfirmed(&mut self, id: u8) {
        if let Some(row) = self.row_mut(id) {
            if row.1 == Status::Pending {
                row.1 = Status::Unconfirmed;
            }
        }
    }

    pub fn retry(&mut self, id: u8) -> Result<Vec<u8>, Error> {
        let row = self
            .row_mut(id)
            .filter(|row| row.1 == Status::Unconfirmed)
            .ok_or(Error::NotRetryable)?;
        row.1 = Status::Pending;
        Ok(row.0.clone())
    }

    /// Only apply a receipt obtained on the pinned peer's link in response to this send.
    pub fn accept(&mut self, expected_id: u8, receipt: &[u8]) -> Result<(), Error> {
        let (id, remainder) = parse_header(receipt)?;
        if !remainder.is_empty() || id != expected_id {
            return Err(Error::UnexpectedReceipt);
        }
        let row = self
            .row_mut(id)
            .filter(|row| row.1 == Status::Pending)
            .ok_or(Error::UnexpectedReceipt)?;
        row.1 = Status::Accepted;
        Ok(())
    }

    fn row_mut(&mut self, id: u8) -> Option<&mut (Vec<u8>, Status)> {
        self.rows.get_mut(usize::from(id.checked_sub(1)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_conflicts_malformed_frames_and_wrong_receipts_without_state_changes() {
        let mut alice = Outbox::default();
        let mut bob = Inbox::default();
        let (id, frame) = alice.queue("hello 👋").unwrap();
        assert_eq!(bob.admit(&[99, 1, b'x']), Err(Error::InvalidFrame));
        assert_eq!(bob.admit(&[1, 1, 255]), Err(Error::InvalidFrame));
        assert_eq!(bob.admit(&[1, 0, b'x']), Err(Error::InvalidFrame));
        assert_eq!(bob.count(), 0);
        assert_eq!(bob.admit(&frame), Ok(Admission::Added([VERSION, id])));
        assert_eq!(bob.admit(&[1, id, b'x']), Err(Error::Conflict));
        assert_eq!(bob.admit(&frame), Ok(Admission::Duplicate([VERSION, id])));
        assert_eq!(bob.count(), 1);
        assert_eq!(bob.text(id), Some("hello 👋".as_bytes()));
        assert_eq!(alice.accept(id, &[1, 2]), Err(Error::UnexpectedReceipt));
        assert_eq!(alice.accept(id, &[1, id, 7]), Err(Error::UnexpectedReceipt));
        assert_eq!(alice.status(id), Some(Status::Pending));
        alice.accept(id, &[VERSION, id]).unwrap();
        alice.unconfirmed(id);
        assert_eq!(alice.status(id), Some(Status::Accepted));
    }

    #[test]
    fn refuses_more_than_the_session_bound_without_reusing_ids() {
        let mut outbox = Outbox::default();
        let mut inbox = Inbox::default();
        assert_eq!(outbox.queue(&"é".repeat(81)), Err(Error::InvalidFrame));
        for expected in 1..=ID_LIMIT {
            let (id, frame) = outbox.queue("synthetic").unwrap();
            assert_eq!(id, expected);
            inbox.admit(&frame).unwrap();
            outbox.accept(id, &[VERSION, id]).unwrap();
        }
        assert_eq!(outbox.queue("extra"), Err(Error::Full));
        assert_eq!(
            inbox.admit(&[VERSION, ID_LIMIT + 1, b'x']),
            Err(Error::InvalidFrame)
        );
        assert_eq!(inbox.count(), usize::from(ID_LIMIT));
    }
}
