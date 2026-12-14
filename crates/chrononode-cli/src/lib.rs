pub mod activity_index_store;
pub mod api;
pub mod archive;
pub mod archive_evidence;
pub mod attestation;
pub mod cli;
pub mod evm;
pub mod index;
pub mod metrics;
pub mod policy_compiler;
pub mod proof_inputs;
pub mod settings;
pub mod storage;
pub mod transfer_watcher;
pub mod verification;

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/chrononode.v1.rs"));
}
