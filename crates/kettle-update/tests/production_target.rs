#[cfg(target_os = "windows")]
#[test]
fn only_windows_x64_msvc_has_a_managed_update_target() {
    // Integration tests exercise the library without its unit-test substitution.
    let supported = cfg!(all(
        target_arch = "x86_64",
        target_vendor = "pc",
        target_env = "msvc"
    ));
    assert_eq!(
        kettle_update::current_target(),
        supported.then_some("x86_64-pc-windows-msvc")
    );
}
