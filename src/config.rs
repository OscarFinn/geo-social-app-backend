pub struct Config {
    pub database_url: String,
    /// Which database `database_url` points at, derived once at startup and
    /// reported on `/health`.
    pub db_kind: DbKind,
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

        let database_url = require_env("DATABASE_URL");
        let db_kind = DbKind::from_database_url(&database_url);

        Self {
            database_url,
            db_kind,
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

/// Which Postgres database the backend is pointed at. `/health` reports this so
/// a client can tell a dev backend apart from prod without querying the db
/// itself — e.g. to avoid firing real media requests while pointed at dev.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbKind {
    Prod,
    Dev,
}

impl DbKind {
    /// Wire values for `/health`'s `db` field.
    pub const PROD: &'static str = "prod";
    pub const DEV: &'static str = "dev";

    /// A database name ending in `_prod` is prod; everything else — including an
    /// empty or unparseable URL — is dev. Failing toward dev is deliberate: the
    /// worst case is placeholders shown against a prod db, never a real
    /// Cloudflare hit against a dev db.
    pub fn from_database_url(url: &str) -> Self {
        let name = url.rsplit('/').next().unwrap_or("");
        let name = name.split('?').next().unwrap_or("");
        if name.ends_with("_prod") {
            DbKind::Prod
        } else {
            DbKind::Dev
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DbKind::Prod => Self::PROD,
            DbKind::Dev => Self::DEV,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_match_is_prod() {
        assert_eq!(
            DbKind::from_database_url("postgres://oscar@localhost/pukkel_prod"),
            DbKind::Prod
        );
    }

    #[test]
    fn plain_name_is_dev() {
        assert_eq!(
            DbKind::from_database_url("postgres://oscar@localhost/geosocial"),
            DbKind::Dev
        );
    }

    #[test]
    fn empty_url_is_dev() {
        assert_eq!(DbKind::from_database_url(""), DbKind::Dev);
    }

    #[test]
    fn query_params_dont_defeat_suffix_match() {
        assert_eq!(
            DbKind::from_database_url("postgres://oscar@localhost/pukkel_prod?sslmode=require"),
            DbKind::Prod
        );
        assert_eq!(
            DbKind::from_database_url("postgres://oscar@localhost/geosocial?sslmode=require"),
            DbKind::Dev
        );
    }
}
