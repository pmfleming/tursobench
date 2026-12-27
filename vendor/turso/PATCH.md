# Turso 0.8.4 Rust wrapper patch

Source: published turso 0.8.4 crate, https://static.crates.io/crates/turso/turso-0.8.4.crate
SHA-256: b2132e5db79a10266c0f9d76ca89433c4b417848c7a0935ae50c613f68118c85
Upstream revision: 72eafab83fee6ad5876657c5861b1fc9e5a39ec1

Public Connection::interrupt and Connection::query_timeout forward to methods
already present in turso_sdk_kit 0.8.4. Database::is_multiprocess_wal_coordinated
reads existing core telemetry so callers can reject read-only legacy fallback.
Builder::no_lock passes the core's existing NoLock open flag, for a caller that
holds its own exclusive lock on the file.
No engine implementation,
version, feature or file-format changes. The upstream MIT text is included in
LICENSE.md from the repository's existing immutable license supplement. Registry
packaging markers and the package-local lockfile are omitted. The workspace uses
its committed lockfile. Real-engine deadline/cancel tests live in
crates/tursobench-db/tests/cases/session.rs.
