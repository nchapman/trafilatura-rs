//! Limits shared by the extraction steps.

/// Repeated texts up to this length are kept.
pub(crate) const MIN_DUPLICATE_LENGTH: usize = 50;

/// Accumulated text beyond this length is not searched for repetitions.
pub(crate) const DEDUPE_SCAN_CAP: usize = 200_000;
