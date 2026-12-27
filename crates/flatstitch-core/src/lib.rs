//! flatstitch core: registration and layout of flatbed-scan tiles.
//!
//! Inputs are scans, not photographs: no perspective and no scale change
//! between tiles, only a small rotation and a translation. Every model in
//! this crate is therefore a rigid transform (rotation + translation,
//! scale fixed at 1) - never a homography. See `docs/TZ_RUST_PORT.uk.md`,
//! requirements F-1 ... F-15, and the Python reference in
//! `flatstitch/registration.py` / `flatstitch/compositor.py`.

pub mod bundle;
pub mod canvas;
pub mod compositor;
mod cv_threads;
pub mod error;
pub mod features;
pub mod geometry;
pub mod graph;
pub mod image;
pub mod inputs;
pub mod memory;
pub mod meta;
pub mod ordered;
pub mod orient;
pub mod pipeline;
pub mod preview;
pub mod ransac;
pub mod register;
pub mod rng;
pub mod scans;
pub mod tiff_out;
pub mod timings;
pub mod verify;

pub use error::{Result, StitchError};
pub use geometry::{Point, Rigid};
pub use graph::{Edge, Poses};
pub use pipeline::{
    search_ahead, stitch, stitch_with, wait_for_abandoned, Background, Downscale, NoObserver,
    Observer, Stage, StitchOptions,
};
pub use scans::Scans;
