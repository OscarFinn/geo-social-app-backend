//! Media. The backend never handles image bytes: it issues short-lived presigned URLs
//! so clients upload directly to R2, then store the public URL. On the way out it owns
//! the reverse — deleting the R2 object when the post or avatar that referenced it goes
//! away (see [`delete`]).

pub mod delete;
pub mod models;
pub mod routes;
