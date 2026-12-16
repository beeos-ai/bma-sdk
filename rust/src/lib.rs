#![doc = include_str!("../README.md")]

#[macro_use]
mod support;

mod client;
mod error;
mod events;
#[rustfmt::skip]
#[path = "generated/resources.rs"]
pub mod resources;
#[rustfmt::skip]
#[path = "generated/types.rs"]
pub mod types;

pub use crate::client::{
    Client, ClientBuilder, DEFAULT_BASE_URL, DEFAULT_MAX_RETRIES, DEFAULT_TIMEOUT, List, Page,
    Request, SDK_VERSION,
};
pub use crate::error::{ApiError, Error, Result};
pub use crate::events::{EventStream, EventStreamRequest, SentStream};

/// Multipart bodies for uploads (`files().upload`, `skills().create`, `skills().versions().create`).
pub mod multipart {
    pub use reqwest::multipart::{Form, Part};
}
