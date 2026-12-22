//! Bounded, versioned binary message envelope for distributed
//! actor transport (`atto.actor-envelope.v1`).
//!
//! Layout (all integers big-endian):
//!
//! ```text
//! magic "ATTO" | version u8 | flags u8 (0) |
//! deadline u64 | epoch u64 | generation u64 |
//! tenant, service, actor, principal, protocol, correlation:
//!   each u16 length + UTF-8 bytes |
//! payload_len u32 | payload bytes
//! ```
//!
//! The whole frame is capped at [`MAX_FRAME_BYTES`] (256 KiB, the
//! same bound as the command envelope). Decoding is strict: bad
//! magic, unknown version, truncated fields, non-UTF-8 ids, or a
//! trailing byte all fail closed. The deadline travels with the
//! frame so the receiver can enforce it against its own clock.

use crate::admission::{Request, MAX_ID_LEN};

/// Envelope version.
pub const VERSION: u8 = 1;
/// Maximum frame size, header included.
pub const MAX_FRAME_BYTES: usize = 256 * 1024;

/// A decoded envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub deadline: u64,
    pub request: Request,
    pub payload: Vec<u8>,
}

/// Encode an envelope. Fails if any id is empty/oversized or the
/// frame would exceed [`MAX_FRAME_BYTES`].
///
/// # Errors
/// Returns an error string describing the first violation.
pub fn encode(deadline: u64, request: &Request, payload: &[u8]) -> Result<Vec<u8>, String> {
    for (name, id) in [
        ("tenant", &request.tenant),
        ("service", &request.service),
        ("actor", &request.actor),
        ("principal", &request.principal),
        ("protocol", &request.protocol),
        ("correlation", &request.correlation),
    ] {
        if id.is_empty() || id.len() > MAX_ID_LEN {
            return Err(format!("{name} id invalid"));
        }
    }
    let mut out = Vec::with_capacity(payload.len() + 128);
    out.extend_from_slice(b"ATTO");
    out.push(VERSION);
    out.push(0); // flags
    out.extend_from_slice(&deadline.to_be_bytes());
    out.extend_from_slice(&request.epoch.to_be_bytes());
    out.extend_from_slice(&request.generation.to_be_bytes());
    for id in [
        &request.tenant,
        &request.service,
        &request.actor,
        &request.principal,
        &request.protocol,
        &request.correlation,
    ] {
        out.extend_from_slice(&(id.len() as u16).to_be_bytes());
        out.extend_from_slice(id.as_bytes());
    }
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    if out.len() > MAX_FRAME_BYTES {
        return Err("frame exceeds MAX_FRAME_BYTES".into());
    }
    Ok(out)
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("frame overflow")?;
        if end > self.buf.len() {
            return Err("truncated frame".into());
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn id(&mut self) -> Result<String, String> {
        let len = self.u16()? as usize;
        if len == 0 || len > MAX_ID_LEN {
            return Err("id length invalid".into());
        }
        let raw = self.take(len)?;
        String::from_utf8(raw.to_vec()).map_err(|_| "id is not UTF-8".to_string())
    }
}

/// Decode a frame strictly. Any violation fails closed.
///
/// # Errors
/// Returns an error string describing the first violation.
pub fn decode(frame: &[u8]) -> Result<Envelope, String> {
    if frame.len() > MAX_FRAME_BYTES {
        return Err("frame exceeds MAX_FRAME_BYTES".into());
    }
    let mut r = Reader { buf: frame, pos: 0 };
    if r.take(4)? != b"ATTO" {
        return Err("bad magic".into());
    }
    if r.u8()? != VERSION {
        return Err("unsupported version".into());
    }
    if r.u8()? != 0 {
        return Err("unknown flags".into());
    }
    let deadline = r.u64()?;
    let epoch = r.u64()?;
    let generation = r.u64()?;
    let tenant = r.id()?;
    let service = r.id()?;
    let actor = r.id()?;
    let principal = r.id()?;
    let protocol = r.id()?;
    let correlation = r.id()?;
    let payload_len = r.u32()? as usize;
    let payload = r.take(payload_len)?.to_vec();
    if r.pos != frame.len() {
        return Err("trailing bytes".into());
    }
    Ok(Envelope {
        deadline,
        request: Request {
            tenant,
            service,
            actor,
            principal,
            protocol,
            correlation,
            generation,
            epoch,
            bytes: payload.len() as u64,
        },
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            tenant: "t".into(),
            service: "s".into(),
            actor: "account-7".into(),
            principal: "alice".into(),
            protocol: "p".into(),
            correlation: "c".into(),
            generation: 2,
            epoch: 7,
            bytes: 3,
        }
    }

    #[test]
    fn round_trips() {
        let frame = encode(30, &request(), b"abc").unwrap();
        let decoded = decode(&frame).unwrap();
        assert_eq!(decoded.deadline, 30);
        assert_eq!(decoded.request, request());
        assert_eq!(decoded.payload, b"abc");
    }

    #[test]
    fn rejects_bad_magic_version_and_trailing_bytes() {
        let mut frame = encode(30, &request(), b"abc").unwrap();
        frame[0] = b'X';
        assert!(decode(&frame).is_err());
        let mut frame = encode(30, &request(), b"abc").unwrap();
        frame[4] = 99;
        assert!(decode(&frame).is_err());
        let mut frame = encode(30, &request(), b"abc").unwrap();
        frame.push(0);
        assert!(decode(&frame).is_err());
    }

    #[test]
    fn rejects_truncation_and_oversize() {
        let frame = encode(30, &request(), b"abc").unwrap();
        assert!(decode(&frame[..frame.len() - 1]).is_err());
        let big = vec![0u8; MAX_FRAME_BYTES];
        assert!(decode(&big).is_err());
        assert!(encode(30, &request(), &vec![0u8; MAX_FRAME_BYTES]).is_err());
    }
}
