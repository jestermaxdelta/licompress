//! Ship-gate switches, one per typed route (docs/plan/PLAN.md section 9). A route that is off
//! makes `plan` return no unit for it; `decode` keeps working for every route.

pub(crate) const JPEG: bool = true;
pub(crate) const ZIP: bool = true;
pub(crate) const PNG: bool = true;
pub(crate) const GZIP: bool = true;
pub(crate) const PDF: bool = true;
pub(crate) const PCM: bool = true;
pub(crate) const PIXELS: bool = true;
