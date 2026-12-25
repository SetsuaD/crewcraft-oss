//! Service accounts' names and addresses (task T620a). The rules are the protocol's (`crewcraft_proto::service`),
//! because a client reads the same addresses (task T620g); the server's code keeps naming them from here.

pub use crewcraft_proto::service::{MAX_NAME, address, name_of, valid_name};
