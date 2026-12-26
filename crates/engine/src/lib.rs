//! Download engine: one file over several connections without a joining step, or a video that comes in many small parts.
mod disk;
mod fetch;
mod limit;
pub mod name;
mod parts;
pub mod plan;

pub use fetch::{About, Control, Engine, Error, Job, Outcome, Saved, State, Status};
pub use limit::{Limiter, Limits};
pub use parts::{Key, Part, PartsJob, Pass, Written};
pub use plan::{Mode, Piece};
pub use reqwest::Url;
