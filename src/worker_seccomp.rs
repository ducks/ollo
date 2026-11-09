//! BPF filter for an offline Linux x86-64 worker. It is defense in depth;
//! namespaces, mounts, resource limits and authority checks remain mandatory.
use std::io::{Result, Write};

const LD_W_ABS: u16 = 0x20;
const JMP_JEQ_K: u16 = 0x15;
const JMP_JGE_K: u16 = 0x35;
const JMP_JSET_K: u16 = 0x45;
const RET_K: u16 = 0x06;
const ARCH_X86_64: u32 = 0xc000003e;
const KILL: u32 = 0x80000000;
const ALLOW: u32 = 0x7fff0000;
const ERRNO: u32 = 0x00050000 | libc::EPERM as u32;
const ENOSYS: u32 = 0x00050000 | libc::ENOSYS as u32;

fn stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}
fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}
fn deny(program: &mut Vec<libc::sock_filter>, syscall: libc::c_long, result: u32) {
    program.push(jump(JMP_JEQ_K, syscall as u32, 0, 1));
    program.push(stmt(RET_K, result));
}

/// Compile a fixed filter. Only x86-64 is supported; other architectures do
/// not get a fallback. The caller must install it before executing a worker.
pub fn write_filter(output: impl Write) -> Result<()> {
    write_filter_inner(output, false)
}

/// Permit IPv4 for a private-network-namespace loopback relay. This filter
/// does not restrict destinations: never use it without a verified private
/// network namespace and a separately constrained provider bridge.
pub fn write_loopback_relay_filter(output: impl Write) -> Result<()> {
    write_filter_inner(output, true)
}

fn write_filter_inner(mut output: impl Write, allow_ipv4: bool) -> Result<()> {
    let mut p = vec![
        stmt(LD_W_ABS, 4),
        jump(JMP_JEQ_K, ARCH_X86_64, 1, 0),
        stmt(RET_K, KILL),
        stmt(LD_W_ABS, 0),
        jump(JMP_JGE_K, 0x40000000, 0, 1),
        stmt(RET_K, KILL),
    ];
    for syscall in [
        libc::SYS_ptrace,
        libc::SYS_bpf,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_open_by_handle_at,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_kcmp,
        libc::SYS_io_uring_setup,
        libc::SYS_kexec_load,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_reboot,
    ] {
        deny(&mut p, syscall, ERRNO);
    }
    // Make libc fall back to clone, whose namespace flags are checked below.
    deny(&mut p, libc::SYS_clone3, ENOSYS);
    p.extend([
        jump(JMP_JEQ_K, libc::SYS_clone as u32, 0, 3),
        stmt(LD_W_ABS, 16),
        jump(
            JMP_JSET_K,
            (libc::CLONE_NEWNS
                | libc::CLONE_NEWCGROUP
                | libc::CLONE_NEWUTS
                | libc::CLONE_NEWIPC
                | libc::CLONE_NEWUSER
                | libc::CLONE_NEWPID
                | libc::CLONE_NEWNET) as u32,
            0,
            1,
        ),
        stmt(RET_K, ERRNO),
        stmt(LD_W_ABS, 0),
        // Socket family checks follow below.
    ]);
    if allow_ipv4 {
        p.extend([
            jump(JMP_JEQ_K, libc::SYS_socket as u32, 1, 0),
            jump(JMP_JEQ_K, libc::SYS_socketpair as u32, 0, 4),
            stmt(LD_W_ABS, 16),
            jump(JMP_JEQ_K, libc::AF_UNIX as u32, 2, 0),
            jump(JMP_JEQ_K, libc::AF_INET as u32, 1, 0),
            stmt(RET_K, ERRNO),
            stmt(RET_K, ALLOW),
        ]);
    } else {
        p.extend([
            jump(JMP_JEQ_K, libc::SYS_socket as u32, 1, 0),
            jump(JMP_JEQ_K, libc::SYS_socketpair as u32, 0, 3),
            stmt(LD_W_ABS, 16),
            jump(JMP_JEQ_K, libc::AF_UNIX as u32, 1, 0),
            stmt(RET_K, ERRNO),
            stmt(RET_K, ALLOW),
        ]);
    }
    for instruction in p {
        output.write_all(&instruction.code.to_ne_bytes())?;
        output.write_all(&[instruction.jt, instruction.jf])?;
        output.write_all(&instruction.k.to_ne_bytes())?;
    }
    Ok(())
}
