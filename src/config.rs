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
    /// Public base URL images are *read* from (the bucket's custom domain, e.g.
    /// `https://media.joinpatina.app`). Distinct from the signing endpoint.
    pub media_public_base_url: String,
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
            media_public_base_url: require_env("MEDIA_PUBLIC_BASE_URL"),
        }
    }
}

fn require_env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} environment variable must be set"))
}
