# Turso 0.8.4 engine build patch

Source: published turso_core 0.8.4 crate, https://static.crates.io/crates/turso_core/turso_core-0.8.4.crate
SHA-256: 3786ce9ed03037eb79100e9927779b6dd004c26193ea4a6e075845f95a68191f
Upstream revision: 72eafab83fee6ad5876657c5861b1fc9e5a39ec1

Rust 1.100 stabilized `Vec::new_in`, which takes precedence over the engine's
own trait method of the same name and stopped the crate from compiling. One call
in `index_method/fts/directory.rs` now names the trait, as upstream's
0.9 prereleases do. It selects the same method as before, so behaviour is unchanged.

`build.rs` no longer asks git for a commit. The published crate finds none when
built from the registry; here it would find this repository's, report it from
`sqlite_source_id()` and rebuild the engine after every commit.

No other source changes: no version, feature or file-format change. The
benchmarks, their manifest entries, the package-local lockfile and registry
packaging markers are omitted. LICENSE.md is the upstream MIT text from the
repository's existing license supplement.
