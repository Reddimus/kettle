use std::process::Command;

#[test]
fn check_update_failure_exits_one_and_prints_to_stderr() {
    let root = kettle_test_support::private_tempdir("kettle-check-update-");
    let mut command = Command::new(env!("CARGO_BIN_EXE_kettle"));
    kettle_test_support::isolate_ctl_registry(&mut command, root.path());
    let output = command
        .arg("--check-update")
        // Port zero cannot have a listening proxy.
        .env("ALL_PROXY", "http://127.0.0.1:0")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(stderr.contains("could not check for updates:"), "{stderr}");
}
