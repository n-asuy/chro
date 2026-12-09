//! Transitional compatibility facade for domain-owned shell support.
//!
//! New support code belongs to its owning feature module. This facade keeps
//! existing shell call sites stable while those modules move to explicit
//! imports and smaller state boundaries.

pub(super) use super::{
    composer::*, conversation::*, palette::*, render::*, right_dock::*, session::*, settings::*,
};
