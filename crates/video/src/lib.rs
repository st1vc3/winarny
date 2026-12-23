//! Decodes video on the GPU for programs that may not use it themselves, such
//! as the part of Firefox that decodes. `winarny-driver` is the side in there.
#![cfg(target_os = "linux")]
#![allow(non_upper_case_globals)] // the C interfaces' names, in patterns

pub mod check;
pub mod decoder;
mod direct3d;
pub mod lock;
pub mod protocol;
