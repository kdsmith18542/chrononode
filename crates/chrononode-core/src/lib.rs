pub mod activity_index;
pub mod adapters;
pub mod address_evidence;
pub mod block;
pub mod chain;
pub mod config;
pub mod dormancy;
pub mod dormancy_v2;
pub mod dormancy_window;
pub mod error;
pub mod evidence;
pub mod merge;
pub mod policy;
pub mod proof;
pub mod public_values;
pub mod signing;
pub mod smt;
pub mod zkvm;

pub use block::{AuxPowInfo, ChronoBlock, ChronoEvent, ChronoTx, MergeProof, MergeStatus};
pub use chain::{
    AddressActivity, BlockModel, ChainAdapter, ChainEvidenceAdapter, DormancyEvidence,
    DormancyEvidenceRequest, StorageBackend, StorageHealth, StoragePointer, TransferEvidence,
};
pub use config::{
    AttestationConfig, CoreConfig, DormancyConfig, PruningConfig, PruningMode, RepairPolicy,
};
pub use dormancy::{DormancyProof, DormancyStatus};
pub use dormancy_v2::{GuestInputV2, ZkCheckpoint};
pub use error::CoreError;
pub use evidence::{DefaultChainEvidenceAdapter, TxLookupBackend};
pub use merge::{MergeAdapter, TrellisMergeAdapter};
pub use proof::MerkleLeaf;
pub use signing::{verify_signature, OperatorKeypair};

pub type Result<T> = std::result::Result<T, CoreError>;
