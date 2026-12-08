//! The System 1 daemon and the main binary must report the same version, or the client would
//! restart the daemon forever.

#[test]
fn system1_reports_the_main_binarys_version() {
    assert_eq!(skillvolution_system1::VERSION, env!("CARGO_PKG_VERSION"));
}
