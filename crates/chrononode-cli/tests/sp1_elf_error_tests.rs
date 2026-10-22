use chrononode_cli::settings::{resolve_sp1_elf_bytes_with, resolve_sp1_elf_path_with};

#[test]
fn sp1_elf_resolution_is_loud_and_env_first() {
    // Save and clear env so this test is hermetic even when run in parallel
    // with other tests that touch CHRONONODE_SP1_ELF.
    let saved = std::env::var("CHRONONODE_SP1_ELF").ok();
    std::env::remove_var("CHRONONODE_SP1_ELF");

    // Missing file errors name both knobs and echo the path.
    let missing = "/nonexistent-chrononode-test/chrononode-zkvm-program".to_string();
    let err = resolve_sp1_elf_bytes_with(Some(missing.clone())).unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("CHRONONODE_SP1_ELF"),
        "error should name env var, got: {msg}"
    );
    assert!(
        msg.contains("sp1_elf_path"),
        "error should name config key, got: {msg}"
    );
    assert!(msg.contains(&missing), "error should echo path, got: {msg}");

    // Env wins over the passed override.
    std::env::set_var("CHRONONODE_SP1_ELF", "/tmp/env-wins-elf");
    let resolved = resolve_sp1_elf_path_with(Some("/tmp/override-loses-elf".to_string()));
    assert_eq!(resolved, "/tmp/env-wins-elf");

    // Restore.
    std::env::remove_var("CHRONONODE_SP1_ELF");
    if let Some(v) = saved {
        std::env::set_var("CHRONONODE_SP1_ELF", v);
    }
}
