use thiserror::Error;

#[derive(Error, Debug)]
pub enum BundlerError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("utf8 error: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("missing section: {0}")]
    MissingSection(String),
    #[error("invalid section: {0}")]
    InvalidSection(String),
    #[error("command failed: {command} (status: {status:?})\n{stderr}")]
    CommandFailure {
        command: String,
        status: Option<i32>,
        stderr: String,
    },
    #[error("verification failed:\n{0}")]
    VerificationFailed(String),
    #[error(transparent)]
    CargoMetadata(#[from] cargo_metadata::Error),
}

pub type Result<T> = std::result::Result<T, BundlerError>;
