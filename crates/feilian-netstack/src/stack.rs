//! Drive a bounded set of `smoltcp` sockets on the TUN inherited from namespace setup.
//!
//! The kernel still owns the command's client sockets; only this relay can supply an
//! upstream stream, and only through the SOCKS5 proxy, which is where policy runs.
//! A flow is created for an opening SYN and dies when the kernel's socket closes; the
//! number of live flows is bounded, and a SYN that arrives at the bound is dropped so
//! the client's own retransmission is the backpressure.
//!
//! Ported from `codex-rs/linux-sandbox/src/managed_tcp_stack.rs` (Apache-2.0,
//! https://github.com/openai/codex). The upstream stream is this port's only
//! structural change: the reference speaks SOCKS5 to a host bridge over TCP, and the
//! relay here speaks it to the daemon over the Unix socket in [`crate::relay`].
//! The flow limit is enforced by [`MAX_FLOWS`] rather than a separate permit pool,
//! because a permit could never be scarcer than the flow table itself.

use std::collections::HashMap;
use std::io;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr};
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use etherparse::{IpNumber, IpSlice, Ipv6ExtensionSlice, TcpSlice};
use smoltcp::iface::{Config, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TunTapInterface};
use smoltcp::socket::tcp::{Socket, SocketBuffer, State};
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpCidr};

use crate::names::Names;

const MTU: usize = 1500;
const MAX_FLOWS: usize = 128;
const WINDOW: usize = 32 * 1024;

/// The readiness probe's destination, owned by the relay and never issued by DNS.
pub const PROBE: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 18, 0, 0)), 9);

struct Packet<'a>(&'a [u8]);
impl RxToken for Packet<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}

// Give smoltcp exactly the frame admitted below. Its ordinary TUN device owns
// transmission, including backpressure and MTU handling.
struct Ingress<'a> {
    device: &'a mut TunTapInterface,
    packet: Option<&'a [u8]>,
}

impl Device for Ingress<'_> {
    type RxToken<'a>
        = Packet<'a>
    where
        Self: 'a;
    type TxToken<'a>
        = <TunTapInterface as Device>::TxToken<'a>
    where
        Self: 'a;

    fn receive(&mut self, now: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        Some((Packet(self.packet.take()?), self.device.transmit(now)?))
    }
    fn transmit(&mut self, now: Instant) -> Option<Self::TxToken<'_>> {
        self.device.transmit(now)
    }
    fn capabilities(&self) -> DeviceCapabilities {
        self.device.capabilities()
    }
}

type Endpoints = (SocketAddr, SocketAddr);

// Allocate a listener only for an opening SYN. smoltcp validates the complete
// packet, tracks sequence numbers, and owns retransmission and flow control.
fn tcp_endpoints(packet: &[u8]) -> Option<(Endpoints, bool)> {
    let ip = IpSlice::from_slice(packet).ok()?;
    if ip.is_fragmenting_payload() || ip.payload_ip_number() != IpNumber::TCP {
        return None;
    }
    // Match the extensions supported by the stack before allocating a listener.
    let supported = match &ip {
        IpSlice::Ipv4(v4) => v4.extensions().auth.is_none(),
        IpSlice::Ipv6(v6) => v6.extensions().clone().into_iter().all(|ext| {
            matches!(ext, Ipv6ExtensionSlice::HopByHop(header) if header.next_header() == IpNumber::TCP)
        }),
    };
    if !supported {
        return None;
    }
    let tcp = TcpSlice::from_slice(ip.payload().payload).ok()?;
    let endpoints = (
        SocketAddr::new(ip.source_addr(), tcp.source_port()),
        SocketAddr::new(ip.destination_addr(), tcp.destination_port()),
    );
    Some((
        endpoints,
        tcp.syn() && !tcp.ack() && !tcp.rst() && !tcp.fin() && tcp.destination_port() != 0,
    ))
}

enum Session {
    Handshake,
    Pending(mpsc::Receiver<UnixStream>),
    Open {
        upstream: UnixStream,
        write_closed: bool,
        read_closed: bool,
    },
    Done,
}

impl Session {
    fn pump(&mut self, socket: &mut Socket<'_>, poll: &mut Vec<libc::pollfd>) -> io::Result<()> {
        if let Self::Pending(result) = self {
            match result.try_recv() {
                Ok(upstream) => {
                    *self = Self::Open {
                        upstream,
                        write_closed: false,
                        read_closed: false,
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
            }
        }
        let Self::Open {
            upstream,
            write_closed,
            read_closed,
        } = self
        else {
            return Ok(());
        };
        if socket.can_recv() {
            socket
                .recv(|bytes| transfer(upstream.write(bytes)))
                .map_err(io::Error::other)??;
        }
        if !socket.may_recv() && !*write_closed {
            upstream.shutdown(Shutdown::Write)?;
            *write_closed = true;
        }
        if !*read_closed && socket.can_send() {
            let n = socket
                .send(|space| transfer(upstream.read(space)))
                .map_err(io::Error::other)??;
            if n == Some(0) {
                socket.close();
                *read_closed = true;
            }
        }
        let mut events = 0;
        if !*read_closed && socket.can_send() {
            events |= libc::POLLIN;
        }
        if socket.can_recv() {
            events |= libc::POLLOUT;
        }
        if events != 0 {
            poll.push(libc::pollfd {
                fd: upstream.as_raw_fd(),
                events,
                revents: 0,
            });
        }
        Ok(())
    }
}

/// One direction of a copy. `WouldBlock` is not an error while the peer is alive.
fn transfer(result: io::Result<usize>) -> (usize, io::Result<Option<usize>>) {
    match result {
        Ok(n) => (n, Ok(Some(n))),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            (0, Ok(None))
        }
        Err(e) => (0, Err(e)),
    }
}

fn interface(tun: &mut TunTapInterface) -> io::Result<Interface> {
    let mut config = Config::new(HardwareAddress::Ip);
    config.random_seed = rand::random();
    let mut iface = Interface::new(config, tun, Instant::ZERO);
    let v4 = Ipv4Addr::new(192, 0, 2, 2);
    let v6 = Ipv6Addr::LOCALHOST;
    let mut addresses_fit = true;
    iface.update_ip_addrs(|ips| {
        for ip in [IpAddr::V4(v4), IpAddr::V6(v6)] {
            addresses_fit &= ips
                .push(IpCidr::new(ip.into(), if ip.is_ipv4() { 32 } else { 128 }))
                .is_ok();
        }
    });
    if !addresses_fit {
        return Err(io::Error::other("insufficient TCP interface addresses"));
    }
    iface
        .routes_mut()
        .add_default_ipv4_route(v4)
        .map_err(io::Error::other)?;
    iface
        .routes_mut()
        .add_default_ipv6_route(v6)
        .map_err(io::Error::other)?;
    // The command's destinations are not the interface's addresses; the stack
    // accepts a packet for any address and answers as that address.
    iface.set_any_ip(true);
    Ok(iface)
}

/// The mutable state of one stack run.
struct Stack {
    iface: Interface,
    sockets: SocketSet<'static>,
    flows: HashMap<Endpoints, (SocketHandle, Session)>,
    poll: Vec<libc::pollfd>,
    proxy: std::path::PathBuf,
}

/// Run the stack until the TUN fails. `started` reports the readiness probe result.
pub fn run(
    fd: OwnedFd,
    proxy: &Path,
    names: Arc<Mutex<Names>>,
    started: mpsc::SyncSender<io::Result<SocketAddr>>,
) -> io::Result<()> {
    set_nonblocking(&fd)?;
    // `from_fd` takes ownership of the descriptor opened in the private namespace.
    let mut tun = TunTapInterface::from_fd(fd.into_raw_fd(), Medium::Ip, MTU)?;
    let iface = interface(&mut tun)?;
    let clock = std::time::Instant::now();
    let mut stack = Stack {
        iface,
        sockets: SocketSet::new(Vec::new()),
        flows: HashMap::new(),
        poll: Vec::with_capacity(MAX_FLOWS + 1),
        proxy: proxy.to_path_buf(),
    };
    let mut started = Some(started);
    loop {
        let now = now(&clock);
        stack.iface.poll_maintenance(now);
        ingress(now, &mut tun, &mut stack)?;
        stack.iface.poll_egress(now, &mut tun, &mut stack.sockets);
        stack.poll.clear();
        stack.poll.push(libc::pollfd {
            fd: tun.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        let pending = stack.service_flows(now, &names, &mut started);
        while stack.iface.poll_egress(now, &mut tun, &mut stack.sockets)
            == PollResult::SocketStateChanged
        {}
        let delay = stack
            .iface
            .poll_delay(now, &stack.sockets)
            .map(|d| d.total_millis().min(i32::MAX as u64) as i32);
        let timeout = if pending {
            delay.unwrap_or(25).min(25)
        } else {
            delay.unwrap_or(-1)
        };
        // SAFETY: all descriptors in poll are owned by tun or live entries in flows.
        let result = unsafe { libc::poll(stack.poll.as_mut_ptr(), stack.poll.len() as _, timeout) };
        if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
    }
}

/// Move whatever the kernel queued on the TUN through the interface.
fn ingress(now: Instant, tun: &mut TunTapInterface, stack: &mut Stack) -> io::Result<()> {
    let Some((rx, _)) = tun.receive(now) else {
        return Ok(());
    };
    rx.consume(|packet| -> io::Result<()> {
        if packet.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let Some((key, syn)) = tcp_endpoints(packet) else {
            return Ok(());
        };
        if syn && !stack.flows.contains_key(&key) {
            if stack.flows.len() == MAX_FLOWS {
                // The kernel retries when a slot opens.
                return Ok(());
            }
            let buffer = || SocketBuffer::new(vec![0; WINDOW]);
            let mut native = Socket::new(buffer(), buffer());
            native.set_timeout(Some(crate::relay::TIMEOUT.into()));
            native.listen(key.1).map_err(io::Error::other)?;
            stack
                .flows
                .insert(key, (stack.sockets.add(native), Session::Handshake));
        }
        stack.iface.poll_ingress_single(
            now,
            &mut Ingress {
                device: tun,
                packet: Some(packet),
            },
            &mut stack.sockets,
        );
        Ok(())
    })
}

impl Stack {
    /// Advance every open flow and build the poll set. Returns whether any flow is
    /// still waiting for its upstream connection.
    fn service_flows(
        &mut self,
        now: Instant,
        names: &Arc<Mutex<Names>>,
        started: &mut Option<mpsc::SyncSender<io::Result<SocketAddr>>>,
    ) -> bool {
        let mut pending = false;
        let poll = &mut self.poll;
        let proxy = self.proxy.clone();
        let sockets = &mut self.sockets;
        self.flows.retain(|&(src, dst), (handle, session)| {
            let native = sockets.get_mut::<Socket>(*handle);
            if !native.is_active() {
                sockets.remove(*handle);
                return false;
            }
            if matches!(session, Session::Handshake)
                && matches!(native.state(), State::Established | State::CloseWait)
            {
                native.set_timeout(None);
                if let Some(started) = started.take() {
                    let result = if dst == PROBE {
                        Ok(src)
                    } else {
                        Err(io::Error::other("unexpected readiness destination"))
                    };
                    let _ = started.send(result);
                    native.close();
                    *session = Session::Done;
                    return true;
                }
                let (reply, result) = mpsc::sync_channel(1);
                let names = Arc::clone(names);
                let proxy = proxy.clone();
                let _ = thread::Builder::new().spawn(move || {
                    match crate::relay::connect(dst, &proxy, &names) {
                        Ok(upstream) => {
                            let _ = reply.send(upstream);
                        }
                        // The command sees this flow reset either way; say why on the
                        // helper's stderr so a refusal is not mistaken for an outage.
                        Err(error) => eprintln!("egress relay: cannot reach {dst}: {error}"),
                    }
                });
                *session = Session::Pending(result);
            }
            let _ = now;
            if let Err(error) = session.pump(native, poll) {
                eprintln!("egress relay: flow {src} -> {dst} aborted: {error}");
                native.abort();
                *session = Session::Done;
            }
            pending |= matches!(session, Session::Pending(_));
            true
        });
        pending
    }
}

fn now(clock: &std::time::Instant) -> Instant {
    Instant::from_micros(clock.elapsed().as_micros() as i64)
}

fn set_nonblocking(fd: &OwnedFd) -> io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}
