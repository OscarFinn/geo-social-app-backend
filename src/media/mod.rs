//! Media. The backend never handles image bytes: it issues short-lived presigned URLs
//! so clients upload directly to R2, then store the resulting object key. The bucket is
//! private — reads go through a Worker that checks a signed per-key capability token
//! (see [`token`]) before serving the object, rather than a public URL. On the way out
//! the backend owns the reverse — deleting the R2 object when the post or avatar that
//! referenced it goes away (see [`delete`]).

pub mod delete;
pub mod models;
pub mod routes;
pub mod token;
