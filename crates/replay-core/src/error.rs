use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("replayinfo binary buffer is too short (got {len} bytes)")]
    BufferTooShort { len: usize },

    #[error("invalid FString length header {raw_len} for remaining {remaining} bytes")]
    InvalidFStringLength { raw_len: i32, remaining: usize },

    #[error("UTF-8 decode error in replayinfo: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),

    #[error("UTF-16LE decode error in replayinfo: {0}")]
    InvalidUtf16(#[from] std::string::FromUtf16Error),

    #[error("JSON parse error in replayinfo: {0}")]
    InvalidJson(#[from] serde_json::Error),

    #[error("replayinfo root JSON value must be an object")]
    JsonNotObject,

    #[error("slot swap requested {requested} items which exceeds cap {cap}")]
    SlotLimitExceeded { requested: usize, cap: usize },

    #[error("cannot free enough active slots: need {needed}, available non-pinned {available}")]
    PinnedSlotsBlockSwap { needed: usize, available: usize },

    #[error("active slot limit must be between 1 and 20, got {0}")]
    InvalidSlotCap(usize),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, CoreError>;
