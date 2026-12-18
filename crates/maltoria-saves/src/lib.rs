//! Local, content-addressed save repository. Portable manifests never contain
//! host paths; callers must resolve logical locations on the current device.
mod model;
mod scan;
mod repository;
pub use model::*;
pub use repository::*;
pub mod identity;
pub mod pack;
pub mod restore;
pub mod remote;
pub mod batch;
pub mod retention;
pub mod legacy;
