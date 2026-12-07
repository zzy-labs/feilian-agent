//! A seccomp filter for the Linux sandbox.
//!
//! bwrap already gives us namespaces, a read-only root and a writable workspace, and
//! `--unshare-net` removes the network. What it does not do is shrink the kernel's
//! attack surface: a sandboxed process may still create nested user namespaces, load
//! modules, poke at other processes with `ptrace`, or open new io_uring rings. Those
//! are not paths out of the sandbox we built — they are paths *around* it, through the
//! kernel, and they are the ones a filter can close cheaply.
//!
//! The policy is a denylist with `EPERM`, not an allowlist: a wrong deny breaks a
//! command loudly and immediately, while a missing allow breaks it in a way that
//! looks like a mystery. The reference implementation makes the same trade for the
//! same reason.
//!
//! The filter is handed to bwrap via `--seccomp FD` rather than applied to ourselves,
//! because bwrap needs `mount` and the namespace syscalls to build the sandbox; the
//! filter must only reach the process inside it.

use std::collections::BTreeMap;

use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, SeccompRule, TargetArch};

/// Syscalls refused with `EPERM` inside the sandbox.
///
/// Grouped so the reason survives a future edit: removing a line should require
/// deleting the group comment above it.
const DENIED: &[i64] = &[
    // Namespaces and mounts: bwrap already built ours, and a nested one widens the
    // kernel surface without giving the command anything it legitimately needs.
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    // Kernel modules and reboot: on a normal host these need privilege, but a
    // sandboxed `CAP_SYS_ADMIN` in a user namespace is enough to try.
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_kexec_file_load,
    libc::SYS_reboot,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    // Cross-process inspection and injection.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_kcmp,
    // Keyrings, tracing and other kernel interfaces with a history of bugs.
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_keyctl,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    libc::SYS_fanotify_init,
    libc::SYS_acct,
    libc::SYS_quotactl,
];

/// Build the classic-BPF program bwrap expects for `--seccomp FD`.
pub(crate) fn program() -> Result<BpfProgram, String> {
    let rules: BTreeMap<i64, Vec<SeccompRule>> = DENIED
        .iter()
        .map(|syscall| (*syscall, Vec::new()))
        .collect();

    let filter = SeccompFilter::new(
        rules,
        // Anything not named above runs.
        SeccompAction::Allow,
        // A named syscall fails with EPERM instead of killing the process: a command
        // that touches one should report a permission error, not vanish.
        SeccompAction::Errno(libc::EPERM as u32),
        arch()?,
    )
    .map_err(|error| error.to_string())?;

    let program: BpfProgram = filter
        .try_into()
        .map_err(|error: seccompiler::BackendError| error.to_string())?;
    Ok(program)
}

/// The BPF program as bytes, for writing to a file that bwrap can read.
pub(crate) fn program_bytes(program: &BpfProgram) -> Vec<u8> {
    // `BpfProgram` is a `Vec<sock_filter>`, a plain-old-data array; copying its bytes
    // is what bwrap's loader reads back. No padding is involved on either supported
    // architecture.
    let bytes = std::mem::size_of_val(program.as_slice());
    // Safety: `sock_filter` is `#[repr(C)]` POD, so every byte of the slice is
    // initialized and the length is the slice's byte size.
    let raw = unsafe { std::slice::from_raw_parts(program.as_ptr().cast::<u8>(), bytes) };
    raw.to_vec()
}

fn arch() -> Result<TargetArch, String> {
    #[cfg(target_arch = "x86_64")]
    {
        Ok(TargetArch::x86_64)
    }
    #[cfg(target_arch = "aarch64")]
    {
        Ok(TargetArch::aarch64)
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        Err("seccomp is only wired for x86_64 and aarch64".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_compiles_for_this_architecture() {
        // A malformed rule set fails here rather than when a user tries to run a
        // command: the filter is built before the process starts.
        let program = program().unwrap_or_else(|error| panic!("build filter: {error}"));
        assert!(!program.is_empty());
    }

    #[test]
    fn namespace_and_module_syscalls_are_denied() {
        // Spot-check the categories rather than the list: a group that silently
        // disappears is what this test is for.
        assert!(DENIED.contains(&libc::SYS_unshare));
        assert!(DENIED.contains(&libc::SYS_ptrace));
        assert!(DENIED.contains(&libc::SYS_init_module));
        assert!(DENIED.contains(&libc::SYS_io_uring_setup));
    }
}
