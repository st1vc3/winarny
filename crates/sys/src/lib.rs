//! The C interfaces that winarny uses for graphics and video, as generate.sh
//! turned them into Rust from the official headers. bindgen has the compiler
//! check the size and layout of every struct.
#![cfg(target_os = "linux")]
#![allow(clippy::all)]
#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, unsafe_op_in_unsafe_fn)]

/// EGL, OpenGL ES, and the memory they draw to.
pub mod gl;
/// NVENC: video encoding on NVIDIA's GPUs.
pub mod nvenc;
/// VA-API: video decoding.
pub mod va;
