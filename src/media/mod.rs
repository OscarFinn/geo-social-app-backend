//! Media uploads. The backend never handles image bytes: it issues short-lived
//! presigned URLs so clients upload directly to R2, then store the public URL.

pub mod models;
pub mod routes;
