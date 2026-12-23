//! What a decoder gives up before it hears from a program: files other than
//! the system's, writing, the network, and starting or touching other
//! programs. If someone took it over, this is all that would hold them.

use std::ffi::CStr;
use std::io::{Error, Result};
use std::mem::size_of_val;

// From linux/landlock.h.
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const WRITE_FILE: u64 = 1 << 1;
const IOCTL_DEV: u64 = 1 << 15;
const ALL_FILES: u64 = (IOCTL_DEV << 1) - 1;
const TCP: u64 = 0b11;
const ABSTRACT_SOCKETS_AND_SIGNALS: u64 = 0b11;
const RULE_PATH_BENEATH: libc::c_int = 1;

#[repr(C)]
struct Ruleset {
    files: u64,
    net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct Rule {
    allowed: u64,
    parent: libc::c_int,
}

fn check(r: libc::c_long) -> Result<libc::c_int> {
    if r < 0 {
        return Err(Error::last_os_error());
    }
    Ok(r as libc::c_int)
}

fn allow(rules: libc::c_int, path: &CStr, allowed: u64) -> Result<()> {
    // SAFETY: a terminated path; the rule outlives the call that reads it.
    unsafe {
        let parent = libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
        if parent < 0 {
            return Ok(()); // what isn't there needs no permission
        }
        let rule = Rule { allowed, parent };
        let r = libc::syscall(libc::SYS_landlock_add_rule, rules, RULE_PATH_BENEATH, &rule, 0);
        let r = check(r);
        libc::close(parent);
        r.map(|_| ())
    }
}

/// Call before anything of the program's is read, and before there are
/// threads. There is no way back.
pub fn down() -> Result<()> {
    let look = READ_FILE | READ_DIR;
    let all = Ruleset {
        files: ALL_FILES,
        net: TCP,
        scoped: ABSTRACT_SOCKETS_AND_SIGNALS,
    };
    // SAFETY: the structs are those of the kernel's interface and outlive the
    // calls that read them.
    unsafe {
        let rules = check(libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &all,
            size_of_val(&all),
            0,
        ))?;
        allow(rules, c"/usr", look)?;
        allow(rules, c"/etc/ld.so.cache", READ_FILE)?;
        allow(rules, c"/sys", look)?;
        allow(rules, c"/dev/dri", look | WRITE_FILE | IOCTL_DEV)?;
        allow(rules, c"/dev/dxg", READ_FILE | WRITE_FILE | IOCTL_DEV)?;
        check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
        check(libc::syscall(libc::SYS_landlock_restrict_self, rules, 0))?;
        libc::close(rules);
    }
    refuse_calls()
}

const NEVER: [libc::c_long; 31] = [
    libc::SYS_execve,
    libc::SYS_execveat,
    libc::SYS_socket,
    libc::SYS_socketpair,
    libc::SYS_connect,
    libc::SYS_bind,
    libc::SYS_listen,
    libc::SYS_accept,
    libc::SYS_accept4,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    libc::SYS_io_uring_setup,
    libc::SYS_bpf,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_userfaultfd,
    libc::SYS_perf_event_open,
    libc::SYS_mount,
    libc::SYS_fsopen,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_chmod,
    libc::SYS_fchmod,
    libc::SYS_fchmodat,
    libc::SYS_shmget,
    libc::SYS_msgget,
];

/// Has the kernel answer these calls with "not permitted".
fn refuse_calls() -> Result<()> {
    const THIS_KIND: u32 = 0xc000_003e; // AUDIT_ARCH_X86_64
    const OTHER_TABLE: u32 = 0x4000_0000; // the same calls by other numbers
    let op = |code: u32, k: u32, yes: usize, no: usize| libc::sock_filter {
        code: code as u16,
        jt: yes as u8,
        jf: no as u8,
        k,
    };
    let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    let equal = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
    let at_least = libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K;
    let end = libc::BPF_RET | libc::BPF_K;
    // From the start of seccomp_data: the call's number, then the kind of code.
    let mut filter = vec![
        op(load, 4, 0, 0),
        op(equal, THIS_KIND, 1, 0),
        op(end, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
        op(load, 0, 0, 0),
        op(at_least, OTHER_TABLE, NEVER.len() + 1, 0),
    ];
    for (i, call) in NEVER.iter().enumerate() {
        filter.push(op(equal, *call as u32, NEVER.len() - i, 0));
    }
    filter.push(op(end, libc::SECCOMP_RET_ALLOW, 0, 0));
    filter.push(op(end, libc::SECCOMP_RET_ERRNO | libc::EPERM as u32, 0, 0));
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: the filter is alive, and the kernel checks and copies it.
    check(unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0, &program) }).map(|_| ())
}
