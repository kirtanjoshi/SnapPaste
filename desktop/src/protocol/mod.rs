//! Wire protocol module for SnapPaste.
//!
//! Implements the custom binary framing protocol defined in Architecture.md §5.
//! This module handles packet encoding/decoding only — no socket I/O.

mod packet;
mod error;

pub use packet::{decode, encode, AuthPayload, HelloPayload, Packet, PacketType, HEADER_SIZE};
#[allow(unused_imports)]
pub use error::ProtocolError;



#[cfg(test)]
mod tests;
