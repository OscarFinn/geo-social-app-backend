pub struct Config {
    pub database_url: String,
    pub jwt_secret: String,
    pub port: u16,
    /// R2 S3-API endpoint (`https://<account-id>.r2.cloudflarestorage.com`) used
    /// to *sign* presigned upload URLs.
    pub r2_account_endpoint: String,
    pub r2_bucket: String,
    pub r2_access_key_id: String,
    pub r2_secret_access_key: String,
    /// Shared secret used to mint and verify per-key media access tokens (see
    /// [`crate::media::token`]). Never sent to a client.
    pub media_signing_secret: String,
}

impl Config {
    pub fn from_env() -> Self {
        dotenvy::dotenv().ok();

        Self {
            database_url: require_env("DATABASE_URL"),
            jwt_secret: require_env("JWT_SECRET"),
            port: std::env::var("PORT")
                .unwrap_or_else(|_| "3000".to_string())
                .parse()
                .expect("PORT must be a number"),
            r2_account_endpoint: require_env("R2_ACCOUNT_ENDPOINT"),
            r2_bucket: require_env("R2_BUCKET"),
            r2_access_key_id: require_env("R2_ACCESS_KEY_ID"),
            r2_secret_access_key: require_env("R2_SECRET_ACCESS_KEY"),
            media_signing_secret: require_env("MEDIA_SIGNING_SECRET"),
        }
    }
}

fn require_env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} environment variable must be set"))
}
