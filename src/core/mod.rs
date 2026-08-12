pub mod message;
pub mod signal;
pub mod cluster;
pub mod crc11;
pub mod flextera_cluster;

pub use message::{FrChannel, FrMessage, FrMessageKind, FrPayload};
pub use crc11::{flexray_frame_crc24, flexray_header_crc11, infer_flexray_header_flags};
pub use flextera_cluster::FlexTeraClusterParams;
pub use signal::Signal;
pub use cluster::{
    frame_key, frame_key_bus, frame_key_channel, frame_key_slot, frame_lookup_key, ByteOrder,
    ClusterFile, ClusterFrame, ClusterSignal, ValueDescription, ValueType,
};
