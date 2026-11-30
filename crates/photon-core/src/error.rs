use std::path::PathBuf;

/// Every fallible engine operation returns an actionable error: what failed, on which input,
/// and (where it applies) what the user can change.
#[derive(Debug, thiserror::Error)]
pub enum PhotonError {
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid FITS file {path}: {reason}")]
    Format { path: PathBuf, reason: String },
    #[error("unsupported input {path}: {reason}")]
    Unsupported { path: PathBuf, reason: String },
    #[error("arithmetic overflow computing {what}")]
    Overflow { what: &'static str },
    #[error("incompatible frames: {0}")]
    Incompatible(String),
    #[error("no viable plan: {0}")]
    NoViablePlan(String),
    #[error(
        "allocating {requested} bytes would exceed the {resource} budget ({in_use} in use of {budget})"
    )]
    OverBudget {
        resource: &'static str,
        requested: u64,
        in_use: u64,
        budget: u64,
    },
    #[error("CUDA error: {0}")]
    Cuda(String),
    #[error("backend unavailable: {0}")]
    BackendUnavailable(String),
    #[error("cancelled")]
    Cancelled,
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
}

impl PhotonError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        PhotonError::Io {
            path: path.into(),
            source,
        }
    }
    pub fn format(path: impl Into<PathBuf>, reason: impl Into<String>) -> Self {
        PhotonError::Format {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

pub type Result<T, E = PhotonError> = std::result::Result<T, E>;
