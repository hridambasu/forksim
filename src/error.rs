//! Error type shared by every component.

/// Errors produced while running nodes, the network or a simulation.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A channel the component depends on was closed, so it cannot make progress.
    #[error("channel closed: {0}")]
    ChannelClosed(&'static str),

    /// A blocking or spawned task panicked or was cancelled.
    #[error("background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),

    /// Chain parameters are inconsistent with each other.
    #[error("invalid chain parameters: {0}")]
    InvalidParams(String),

    /// A simulation finished but did not meet one of its acceptance thresholds.
    #[error("simulation check failed: {0}")]
    CheckFailed(String),
}

/// Convenience alias used throughout the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;
