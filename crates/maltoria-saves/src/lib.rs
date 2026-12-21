//! Local, content-addressed save repository. Portable manifests never contain
//! host paths; callers must resolve logical locations on the current device.
mod model;
mod publication;
mod repository;
mod scan;
pub use publication::rename_noreplace_path;
pub use scan::discovery;
pub use model::*;
pub use repository::*;
pub mod archive_install;
pub mod batch;
pub mod identity;
pub mod legacy;
pub mod pack;
pub mod remote;
pub mod restore;
pub mod retention;
