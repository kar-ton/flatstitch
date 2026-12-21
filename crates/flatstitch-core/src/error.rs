//! Typed errors of the stitching pipeline (TZ F-15), with messages taken
//! from the shared translation catalogs.

use std::fmt;
use std::path::PathBuf;

use flatstitch_i18n::t;

#[derive(Debug)]
pub enum StitchError {
    /// Fewer than two inputs.
    NeedTwoImages,
    /// No pair of tiles could be registered.
    NoMatches,
    /// An input could not be read or decoded.
    CannotRead(PathBuf),
    /// The canvas or an output buffer could not be allocated.
    OutOfMemory {
        bytes: u64,
    },
    /// Even one tile at a time would exceed the memory budget (Ш-7).
    NotEnoughMemory {
        path: PathBuf,
        need: u64,
        budget: u64,
    },
    /// A numeric option is outside its accepted range (Я-3).
    InvalidOption {
        name: &'static str,
        value: String,
        min: String,
        max: String,
    },
    /// The output file exists and overwriting was not allowed (К-5).
    OutputExists(PathBuf),
    /// The output file is one of the inputs (К-5).
    OutputIsInput(PathBuf),
    /// The caller asked to stop.
    Cancelled,
    /// Writing the output failed.
    Io(std::io::Error),
    OpenCv(opencv::Error),
}

pub type Result<T> = std::result::Result<T, StitchError>;

impl fmt::Display for StitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StitchError::NeedTwoImages => f.write_str(&t!("pipeline.error.need_two_images")),
            StitchError::NoMatches => f.write_str(&t!("pipeline.error.no_matches")),
            StitchError::CannotRead(p) => {
                f.write_str(&t!("io.error.cannot_read", path = p.display()))
            }
            StitchError::OutOfMemory { bytes } => f.write_str(&t!(
                "pipeline.error.out_of_memory",
                mb = bytes / (1024 * 1024)
            )),
            StitchError::NotEnoughMemory { path, need, budget } => f.write_str(&t!(
                "pipeline.error.not_enough_memory",
                path = path.display(),
                need = need.div_ceil(1 << 20),
                budget = budget / (1 << 20)
            )),
            StitchError::InvalidOption {
                name,
                value,
                min,
                max,
            } => f.write_str(&t!(
                "pipeline.error.invalid_option",
                name = name,
                value = value,
                min = min,
                max = max
            )),
            StitchError::OutputExists(p) => {
                f.write_str(&t!("pipeline.error.output_exists", path = p.display()))
            }
            StitchError::OutputIsInput(p) => {
                f.write_str(&t!("pipeline.error.output_is_input", path = p.display()))
            }
            StitchError::Cancelled => f.write_str(&t!("pipeline.error.cancelled")),
            StitchError::Io(e) => e.fmt(f),
            StitchError::OpenCv(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for StitchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StitchError::Io(e) => Some(e),
            StitchError::OpenCv(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StitchError {
    fn from(e: std::io::Error) -> Self {
        StitchError::Io(e)
    }
}

impl From<opencv::Error> for StitchError {
    fn from(e: opencv::Error) -> Self {
        StitchError::OpenCv(e)
    }
}

/// Allocate a zero-filled buffer, reporting failure as a typed error
/// instead of aborting the process.
pub(crate) fn try_zeroed<T: Clone + Default>(len: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| StitchError::OutOfMemory {
            bytes: (len as u64).saturating_mul(std::mem::size_of::<T>() as u64),
        })?;
    v.resize(len, T::default());
    Ok(v)
}
