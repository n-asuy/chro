//! One typed backend API for native and browser transports.
pub mod backend;
pub mod feeds;
#[cfg_attr(test, allow(dead_code))]
pub mod rt;
pub use backend::{Backend, HttpAdapter};

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
mod tests;
