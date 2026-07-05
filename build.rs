// sqlx::migrate!("./migrations") embeds the migration set at compile time; without this,
// adding a migration file does not trigger a rebuild and a stale binary panics at startup
// with VersionMissing when it meets a database already carrying the newer migration.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
