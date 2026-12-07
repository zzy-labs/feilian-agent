//! Build the private network namespace the sandboxed command runs in.
//!
//! This runs in the trusted relay helper *before* bubblewrap, so the command inherits
//! the namespace instead of creating one: a namespace created by bwrap would either
//! have no route (and the relay would be unreachable) or a raw one (and nothing would
//! be filtered). Here the only interface with a route is a TUN whose other end is the
//! relay's user-space stack, plus loopback for the command-local DNS responder.
//!
//! Address plan, unchanged from the reference implementation:
//!
//! - TUN `192.0.2.1/32` + `2001:db8::1/128`, the two addresses the stack answers for
//!   and the default routes point at;
//! - resolver `127.0.0.53:53` (UDP and TCP), where `/etc/resolv.conf` inside the
//!   sandbox points;
//! - no other interface is brought up and no other route exists.
//!
//! Ported from `codex-rs/linux-sandbox/src/tcp_namespace.rs` and the loopback helper
//! in `proxy_routing.rs` (Apache-2.0, https://github.com/openai/codex).

use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

use rustix::thread::{CapabilitySet, CapabilitySets, UnshareFlags};

/// Interface names, NUL-terminated because `if_nametoindex` takes a C string;
/// `IFNAMSIZ` is 16 including the terminator.
const TUN_NAME: &std::ffi::CStr = c"feiliantun";
const LOOPBACK_NAME: &std::ffi::CStr = c"lo";

/// `linux/ipv6_route.h`; libc's `in6_rtmsg` fields are private, so the layout is
/// restated here and checked against the real type below.
#[repr(C)]
struct Ipv6Route {
    dst: libc::in6_addr,
    src: libc::in6_addr,
    gateway: libc::in6_addr,
    kind: u32,
    dst_len: u16,
    src_len: u16,
    metric: u32,
    info: libc::c_ulong,
    flags: u32,
    ifindex: libc::c_int,
}
const _: () = assert!(std::mem::size_of::<Ipv6Route>() == std::mem::size_of::<libc::in6_rtmsg>());

/// The descriptors the relay needs, all owned by the helper from here on.
pub struct Namespace {
    pub tun: OwnedFd,
    pub dns_udp: UdpSocket,
    pub dns_tcp: TcpListener,
}

/// Create the user and network namespace, the TUN device and the resolver sockets.
///
/// Must be called before anything else is spawned: the unshare applies to the whole
/// current process (here, the single-threaded relay helper).
pub fn create() -> io::Result<Namespace> {
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    // SAFETY: the relay helper is single-threaded and owns its descriptor table; it
    // never returns to the caller's namespace after this call.
    step("create the user and network namespace", unsafe {
        rustix::thread::unshare_unsafe(UnshareFlags::NEWUSER | UnshareFlags::NEWNET)
            .map_err(io::Error::from)
    })?;
    step(
        "map the caller's uid",
        fs::write("/proc/self/uid_map", format!("{uid} {uid} 1\n")),
    )?;
    step(
        "disable setgroups",
        fs::write("/proc/self/setgroups", "deny"),
    )?;
    step(
        "map the caller's gid",
        fs::write("/proc/self/gid_map", format!("{gid} {gid} 1\n")),
    )?;

    let tun = step("open the TUN device", open_tun())?;
    step("bring loopback up", ensure_loopback_interface_up())?;
    let index = step("configure the TUN address", configure_tun(&tun))?;
    step("add the IPv4 default route", configure_ipv4())?;
    step("add the IPv6 route", configure_ipv6(index))?;
    let (dns_udp, dns_tcp) = step("bind the resolver", bind_resolver())?;
    step("drop capabilities", drop_capabilities(uid))?;

    Ok(Namespace {
        tun,
        dns_udp,
        dns_tcp,
    })
}

/// Name the setup step in an error. A bare `ENODEV` from one of a dozen ioctls is
/// not a diagnosable failure.
fn step<T>(what: &str, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{what}: {error}")))
}

fn open_tun() -> io::Result<OwnedFd> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open("/dev/net/tun")?;
    let fd = file.as_raw_fd();
    let mut request: libc::ifreq = zeroed();
    copy_interface_name(&mut request, TUN_NAME.to_bytes());
    // `IFF_TUN` delivers bare IP packets; `IFF_NO_PI` omits the 4-byte packet header
    // the kernel would otherwise prepend, which smoltcp does not expect.
    request.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as i16;
    ioctl(fd, libc::TUNSETIFF, &mut request)?;
    Ok(file.into())
}

/// Bring `lo` up and give it 127.0.0.1/8, so the resolver address is reachable.
fn ensure_loopback_interface_up() -> io::Result<()> {
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let result = configure_loopback(fd);
    // SAFETY: `fd` is a plain socket owned by this function and closed exactly once.
    unsafe { libc::close(fd) };
    result
}

fn configure_loopback(fd: RawFd) -> io::Result<()> {
    let mut request: libc::ifreq = zeroed();
    copy_interface_name(&mut request, LOOPBACK_NAME.to_bytes());
    ioctl(fd, libc::SIOCGIFFLAGS as libc::Ioctl, &mut request)?;
    // SAFETY: `ifru_flags` is the integer member the flags ioctls read and write;
    // reading it is unsafe because the union is not annotated with a variant.
    let flags = unsafe { request.ifr_ifru.ifru_flags };
    request.ifr_ifru.ifru_flags = flags | libc::IFF_UP as i16;
    ioctl(fd, libc::SIOCSIFFLAGS as libc::Ioctl, &mut request)?;

    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: libc::htonl(libc::INADDR_LOOPBACK),
        },
        sin_zero: [0; 8],
    };
    let mut request: libc::ifreq = zeroed();
    copy_interface_name(&mut request, LOOPBACK_NAME.to_bytes());
    // SAFETY: `ifru_addr` is the sockaddr member of the ifreq union and `address` is
    // a properly initialised `sockaddr_in`; the cast is the one the ioctl expects.
    request.ifr_ifru.ifru_addr =
        unsafe { *(&address as *const libc::sockaddr_in).cast::<libc::sockaddr>() };
    match ioctl(fd, libc::SIOCSIFADDR as libc::Ioctl, &mut request) {
        Err(error) if error.raw_os_error() == Some(libc::EEXIST) => Ok(()),
        other => other,
    }
}

/// Give the TUN its IPv4 address and netmask, and return its interface index.
fn configure_tun(tun: &OwnedFd) -> io::Result<i32> {
    let control = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if control < 0 {
        return Err(io::Error::last_os_error());
    }
    let result = configure_tun_addresses(control, tun);
    // SAFETY: `control` is a plain socket owned by this function and closed once.
    unsafe { libc::close(control) };
    result
}

fn configure_tun_addresses(control: RawFd, tun: &OwnedFd) -> io::Result<i32> {
    let _ = tun;
    let mut request: libc::ifreq = zeroed();
    copy_interface_name(&mut request, TUN_NAME.to_bytes());
    ioctl(control, libc::SIOCGIFFLAGS as libc::Ioctl, &mut request)?;
    // SAFETY: as in `configure_loopback`: the flags member is the one this ioctl uses.
    let flags = unsafe { request.ifr_ifru.ifru_flags };
    request.ifr_ifru.ifru_flags = flags | libc::IFF_UP as i16;
    ioctl(control, libc::SIOCSIFFLAGS as libc::Ioctl, &mut request)?;

    let index = unsafe { libc::if_nametoindex(TUN_NAME.as_ptr()) } as i32;
    if index == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut address: libc::sockaddr_in = zeroed();
    address.sin_family = libc::AF_INET as _;
    // 192.0.2.1/32: the stack answers for this address and the default route points
    // at it. The address is documentation-range, never dialed.
    address.sin_addr.s_addr = u32::from_ne_bytes([192, 0, 2, 1]);
    // SAFETY: the union member is a `sockaddr` and the value is an initialised
    // `sockaddr_in`; this is the cast the ioctl documents.
    request.ifr_ifru.ifru_addr =
        unsafe { *(&address as *const libc::sockaddr_in).cast::<libc::sockaddr>() };
    ioctl(control, libc::SIOCSIFADDR as libc::Ioctl, &mut request)?;

    address.sin_addr.s_addr = u32::MAX;
    // SAFETY: as above.
    request.ifr_ifru.ifru_netmask =
        unsafe { *(&address as *const libc::sockaddr_in).cast::<libc::sockaddr>() };
    ioctl(control, libc::SIOCSIFNETMASK as libc::Ioctl, &mut request)?;
    Ok(index)
}

/// Install the default IPv4 route over the TUN, so every destination reaches the
/// stack instead of failing with "network unreachable" before policy can see it.
fn configure_ipv4() -> io::Result<()> {
    let control = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if control < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut iface: libc::ifreq = zeroed();
    copy_interface_name(&mut iface, TUN_NAME.to_bytes());
    let mut route: libc::rtentry = zeroed();
    route.rt_dst.sa_family = libc::AF_INET as _;
    route.rt_genmask.sa_family = libc::AF_INET as _;
    route.rt_gateway.sa_family = libc::AF_INET as _;
    route.rt_flags = libc::RTF_UP;
    route.rt_dev = iface.ifr_name.as_mut_ptr();
    let result = ioctl(control, libc::SIOCADDRT as libc::Ioctl, &mut route);
    // SAFETY: `control` is a plain socket owned by this function and closed once.
    unsafe { libc::close(control) };
    result
}

fn configure_ipv6(index: i32) -> io::Result<()> {
    let fd = unsafe { libc::socket(libc::AF_INET6, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let result = configure_ipv6_addresses(fd, index);
    // SAFETY: `fd` is a plain socket owned by this function and closed once.
    unsafe { libc::close(fd) };
    result
}

fn configure_ipv6_addresses(fd: RawFd, index: i32) -> io::Result<()> {
    let mut request: libc::in6_ifreq = zeroed();
    request.ifr6_addr.s6_addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).octets();
    request.ifr6_prefixlen = 128;
    request.ifr6_ifindex = index;
    ioctl(fd, libc::SIOCSIFADDR as libc::Ioctl, &mut request)?;

    let mut route: Ipv6Route = zeroed();
    route.ifindex = index;
    route.flags = u32::from(libc::RTF_UP);
    route.metric = 1;
    ioctl(fd, libc::SIOCADDRT as libc::Ioctl, &mut route)
}

/// Bind the resolver on loopback: UDP for ordinary lookups, TCP for large answers.
fn bind_resolver() -> io::Result<(UdpSocket, TcpListener)> {
    let address = (Ipv4Addr::new(127, 0, 0, 53), 53);
    Ok((UdpSocket::bind(address)?, TcpListener::bind(address)?))
}

/// Drop the capabilities the namespace setup needed.
///
/// `CAP_NET_ADMIN` was only required to create and configure the TUN, and
/// `CAP_NET_BIND_SERVICE` only to bind port 53; the relay and bubblewrap need
/// neither, and keeping them would leave the helper able to reconfigure the
/// network after the plan is fixed.
fn drop_capabilities(uid: u32) -> io::Result<()> {
    // Linux 5.12+ needs SETFCAP to map the parent UID 0 into bubblewrap's nested
    // namespace; an ordinary user keeps nothing.
    let keep = if uid == 0 {
        CapabilitySet::SETFCAP
    } else {
        CapabilitySet::empty()
    };
    rustix::thread::set_no_new_privs(true)?;
    rustix::thread::set_capabilities(
        None,
        CapabilitySets {
            effective: keep,
            permitted: keep,
            inheritable: CapabilitySet::empty(),
        },
    )?;
    Ok(())
}

fn copy_interface_name(request: &mut libc::ifreq, name: &[u8]) {
    // `ifr_name` is `[c_char; IFNAMSIZ]`; the caller's names are shorter.
    for (slot, byte) in request.ifr_name.iter_mut().zip(name.iter().copied()) {
        *slot = byte as libc::c_char;
    }
}

fn zeroed<T>() -> T {
    // SAFETY: every use is an ioctl record made of integers, byte arrays and nullable
    // pointers, for which all-zero is a valid initial state.
    unsafe { std::mem::zeroed() }
}

/// Run one ioctl, pairing the request number with its ABI record at the call site.
fn ioctl<T>(fd: RawFd, request: libc::Ioctl, record: &mut T) -> io::Result<()> {
    // SAFETY: the caller pairs each request number with the record type that ioctl
    // documents for it.
    if unsafe { libc::ioctl(fd, request, record) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
