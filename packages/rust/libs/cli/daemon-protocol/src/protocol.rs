//! Wire protocol: message types and the length-prefixed JSON frame codec.
//!
//! Every message carries lease counters, identities, priorities, grants and
//! estimates and scheduling hints. Unknown fields are ignored on decode, so a field a client
//! adds never reaches the daemon's state.

use crate::status::Snapshot;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

/// The largest frame body either side accepts, in bytes.
pub const FRAME_LIMIT: usize = 64 * 1024;

/// The latest protocol version supported by this daemon.
pub const PROTOCOL: Version = Version {
    major: 1,
    minor: RECORD_MINOR,
};

/// Optional scheduling hint for strict record evaluations.
pub const RECORD_MINOR: u32 = 2;

/// The first minor version carrying the status exchange.
pub const STATUS_MINOR: u32 = 1;

/// The longest check identity a hello may carry, in bytes.
pub const MAX_IDENTITY_BYTES: usize = 256;

/// Request identifier chosen by the client, unique among its requests in flight.
pub type RequestId = u64;

/// Lease identifier assigned by the daemon.
pub type LeaseId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
}

/// The version both sides use, or the daemon's rejection of a foreign major.
pub fn negotiate(daemon: Version, client: Version) -> Result<Version, VersionMismatch> {
    if daemon.major != client.major {
        return Err(VersionMismatch {
            daemon: daemon.major,
            client: client.major,
        });
    }
    Ok(Version {
        major: daemon.major,
        minor: daemon.minor.min(client.minor),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionMismatch {
    pub daemon: u32,
    pub client: u32,
}

impl VersionMismatch {
    pub fn message(&self) -> String {
        format!(
            "protocol major version {} is not supported; this daemon speaks major version {}",
            self.client, self.daemon
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Priority {
    Interactive,
    #[default]
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeaseKind {
    Eval,
    Build,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EvalKind {
    Planner,
    Catalog,
    Profiling,
    Cutoff,
}

/// What an acquire asks for: an eval of one kind, or a number of build job slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LeaseRequest {
    Eval { eval: EvalKind },
    Build { slots: u32 },
}

impl LeaseRequest {
    pub fn kind(&self) -> LeaseKind {
        match self {
            Self::Eval { .. } => LeaseKind::Eval,
            Self::Build { .. } => LeaseKind::Build,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    Hello {
        version: Version,
        identity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<Priority>,
    },
    Acquire {
        request_id: RequestId,
        lease: LeaseRequest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        estimated_memory_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record_key: Option<u64>,
    },
    Release {
        lease_id: LeaseId,
    },
    /// Request the daemon's read-only status snapshot; needs minor 1 or higher.
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RejectReason {
    /// The hello named a protocol major version the daemon does not speak.
    Version,
    /// The frame was not a valid UTF-8 JSON message.
    Malformed,
    /// The frame exceeded [`FRAME_LIMIT`].
    FrameTooLarge,
    /// The message was valid but not allowed in the connection's state.
    Protocol,
    /// No hello arrived within the hello deadline.
    HelloTimeout,
    /// The hello identity exceeded [`MAX_IDENTITY_BYTES`].
    IdentityTooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BusyReason {
    /// The daemon's queue of waiting acquire requests is full.
    QueueFull,
    /// The connection is beyond the daemon's connection bound.
    ConnectionLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoodbyeReason {
    Shutdown,
}

// Not `Eq`: the snapshot carries pressure figures as floats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    Welcome {
        version: Version,
        lease_kinds: Vec<LeaseKind>,
        heartbeat_interval_ms: u64,
    },
    Reject {
        reason: RejectReason,
        message: String,
    },
    Admitted {
        request_id: RequestId,
        lease_id: LeaseId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slots: Option<u32>,
    },
    Busy {
        request_id: RequestId,
        reason: BusyReason,
    },
    Heartbeat,
    Goodbye {
        reason: GoodbyeReason,
    },
    /// The answer to one [`ClientMessage::Status`]: the live machine state.
    /// Boxed: the snapshot is far larger than every other variant.
    Snapshot(Box<Snapshot>),
}

/// Why a frame could not be read from the stream.
#[derive(Debug)]
pub enum ReadError {
    /// The peer closed the stream at a frame boundary.
    Closed,
    /// The length prefix announced a body over [`FRAME_LIMIT`].
    TooLarge(usize),
    Io(io::Error),
}

/// Encode one message as a big-endian `u32` length prefix and a JSON body.
pub fn encode<T: Serialize>(message: &T) -> Vec<u8> {
    let body = serde_json::to_vec(message).expect("protocol messages always serialize");
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    frame
}

pub fn write_message<T: Serialize>(writer: &mut impl Write, message: &T) -> io::Result<()> {
    writer.write_all(&encode(message))?;
    writer.flush()
}

/// Read one frame body without allocating for an oversized length prefix.
pub fn read_frame(reader: &mut impl Read) -> Result<Vec<u8>, ReadError> {
    let mut prefix = [0_u8; 4];
    match reader.read_exact(&mut prefix) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(ReadError::Closed);
        }
        Err(error) => return Err(ReadError::Io(error)),
    }
    let length = u32::from_be_bytes(prefix) as usize;
    if length > FRAME_LIMIT {
        return Err(ReadError::TooLarge(length));
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).map_err(ReadError::Io)?;
    Ok(body)
}

/// Decode a frame body; the error text describes the parse failure.
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    serde_json::from_slice(body).map_err(|error| error.to_string())
}

/// Read and decode one message, folding decode failures into an I/O error.
pub fn read_message<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let body = read_frame(reader).map_err(|error| match error {
        ReadError::Closed => io::Error::from(io::ErrorKind::UnexpectedEof),
        ReadError::TooLarge(length) => io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {length} bytes exceeds the frame limit"),
        ),
        ReadError::Io(error) => error,
    })?;
    decode(&body).map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))
}
