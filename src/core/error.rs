use thiserror::Error;

#[derive(Debug, Error)]
pub enum CmsError {
    #[error("not found: {0}")]
    NotFound(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("workflow error: {0}")]
    Workflow(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, CmsError>;

/// An error and its sources, outermost first, as one line (`a: b: c`), for logs. A source
/// whose text the message so far already contains is skipped, as many errors embed their
/// cause in their own message.
pub fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(e) = source {
        let msg = e.to_string();
        if !msg.is_empty() && !out.contains(&msg) {
            out.push_str(": ");
            out.push_str(&msg);
        }
        source = e.source();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Error)]
    #[error("outer")]
    struct Outer(#[source] std::io::Error);

    #[derive(Debug, Error)]
    #[error("wrapped: {0}")]
    struct Embeds(#[source] std::io::Error);

    #[test]
    fn chains_sources_without_repeating_them() {
        let io = || std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        assert_eq!(error_chain(&Outer(io())), "outer: refused");
        assert_eq!(error_chain(&Embeds(io())), "wrapped: refused");
        assert_eq!(error_chain(&io()), "refused");
    }
}
