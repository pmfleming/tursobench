# Turso 0.8.3 engine build patch

Source: published turso_core 0.8.3 crate, https://static.crates.io/crates/turso_core/turso_core-0.8.3.crate
SHA-256: 810ee7b139fd6aa9304cb2fa278c1be0bb964c92457e2a24c1d384196ce5e217
Upstream revision: 607bff9fd0e547a25a97b3bf06e83bcc5d99d53c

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
