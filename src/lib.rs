//! Durable state and policy primitives for Ollo.
pub mod agent;
pub mod capability;
pub mod claux_gate;
#[cfg(unix)]
pub mod claux_ipc;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod coordination;
pub mod eval;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod managed_worker;
#[cfg(target_os = "linux")]
pub mod patch_apply;
pub mod patch_check;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod patch_promote;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod patch_verify;
pub mod provider;
pub mod provider_bridge;
pub mod schedule;
pub mod service;
pub mod store;
pub mod supervisor;
#[cfg(target_os = "linux")]
pub mod worker_cgroup;
#[cfg(target_os = "linux")]
mod worker_read;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod worker_seccomp;
pub mod workspace;
