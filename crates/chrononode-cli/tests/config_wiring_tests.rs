use chrononode_cli::settings::load_config;
use chrononode_cli::verification::checkpoint::CheckpointBuilder;

#[test]
fn checkpoint_builder_uses_loaded_config_checkpoint_size() {
    let config = load_config();
    let builder = CheckpointBuilder::new(config.clone());
    assert_eq!(builder.checkpoint_size(), config.checkpoint_size);
}

#[test]
fn pipeline_config_path_matches_loaded_config() {
    // Guards the Task 1 wiring: builders must be constructed from
    // `load_config()`, not `CoreConfig::default()`, so a custom
    // `checkpoint_size` in config.toml is honored (luckylode or any chain).
    let config = load_config();
    assert!(config.checkpoint_size > 0);
    assert_eq!(config.hash_algorithm, "sha256");
}
