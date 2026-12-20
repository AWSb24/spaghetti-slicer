//! Geometry, meshes, layering and polygon operations. Must stay free of file system, network and UI dependencies.
//!
//! All lengths are millimetres.

mod boolean;
mod cut;
pub mod diagnostics;
pub mod medial;
pub mod mesh;
pub mod parallel;
pub mod png;
pub mod polygon;
pub mod primitives;
pub mod repair;
pub mod slice;
pub mod text;
pub mod thumbnail;

pub use cut::{DOWEL_WALL, Dowels};
pub use diagnostics::{Diagnose, Diagnostic, Diagnostics, Severity};
pub use mesh::{Mesh, SeamPaint, SupportPaint};
pub use parallel::parallel_map;
pub use polygon::{Contour, Point, Shape, Shapes};
pub use repair::MeshRepair;
