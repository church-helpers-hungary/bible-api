//! Turns on `cfg(licensed_headings)` when the copyrighted heading sets are present locally.
//! They are never committed (docs/LICENSED_DATA.md). `REQUIRE_LICENSED_HEADINGS=1` (set by
//! infra/build.sh, the production bundle) makes a missing file an error instead of a fallback.
fn main() {
    const FILE: &str = "src/v2/data/headings_licensed.rs";
    println!("cargo::rustc-check-cfg=cfg(licensed_headings)");
    println!("cargo::rerun-if-changed={FILE}");
    println!("cargo::rerun-if-env-changed=REQUIRE_LICENSED_HEADINGS");
    if std::path::Path::new(FILE).exists() {
        println!("cargo::rustc-cfg=licensed_headings");
    } else if std::env::var("REQUIRE_LICENSED_HEADINGS").is_ok_and(|v| v == "1") {
        panic!("{FILE} is missing: a production build would lose the Hungarian section headings");
    }
}
