use std::sync::Arc;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use sqlx::PgPool;
use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    /// S3 client pointed at Cloudflare R2, used only to sign presigned upload URLs.
    pub s3: aws_sdk_s3::Client,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        let s3 = build_r2_client(&config);
        Self {
            pool,
            config: Arc::new(config),
            s3,
        }
    }
}

/// Construct an S3 client for R2. This is offline — it never contacts R2 — so it
/// is safe to call in tests with dummy credentials. Path-style addressing keeps
/// the bucket in the URL path, which R2 expects.
fn build_r2_client(config: &Config) -> aws_sdk_s3::Client {
    let creds = Credentials::new(
        config.r2_access_key_id.as_str(),
        config.r2_secret_access_key.as_str(),
        None,
        None,
        "r2-static",
    );
    let s3_config = aws_sdk_s3::config::Builder::new()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("auto"))
        .endpoint_url(config.r2_account_endpoint.clone())
        .credentials_provider(creds)
        .force_path_style(true)
        .build();
    aws_sdk_s3::Client::from_conf(s3_config)
}
