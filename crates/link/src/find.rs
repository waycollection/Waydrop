//! Finds other devices on the same network, and lets them find this one.
//!
//! A device calls out to all others now and then, and those that hear it answer it directly. What
//! they say is only a hint of where to connect: who's there shows once connected, by its key.

use crate::{Device, Key, Kind};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const PORT: u16 = 47810;
const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 68);

#[derive(Serialize, Deserialize)]
struct Call {
    waydrop: u32,
    key: Key,
    name: String,
    kind: Kind,
    port: u16,
    /// Whether it wants to hear from the others.
    asks: bool,
}

/// A device that answered, and where to connect to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub device: Device,
    pub at: SocketAddr,
}

/// Can be found for as long as it's kept.
pub struct Finder {
    socket: UdpSocket,
    call: Vec<u8>,
    stop: Arc<AtomicBool>,
}

impl Finder {
    /// `port` is where [`crate::listen`] waits. `found` gets every device that's heard, again
    /// each time it is.
    pub fn new(me: Device, port: u16, mut found: impl FnMut(Found) + Send + 'static) -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)).into())?;
        let socket = UdpSocket::from(socket);
        socket.set_broadcast(true)?;
        // Without a network it can't join; broadcasts still come once there is one.
        socket.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED).ok();
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;

        let call = |asks| {
            serde_json::to_vec(&Call { waydrop: 1, key: me.key, name: me.name.clone(), kind: me.kind, port, asks }).expect("plain values")
        };
        let (question, answer) = (call(true), call(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (hears, stopped, own) = (socket.try_clone()?, stop.clone(), me.key);
        std::thread::Builder::new().name("waydrop finder".into()).spawn(move || {
            let mut packet = [0; 2048];
            while !stopped.load(Ordering::Relaxed) {
                let Ok((length, from)) = hears.recv_from(&mut packet) else { continue };
                let Ok(call) = serde_json::from_slice::<Call>(&packet[..length]) else { continue };
                if call.waydrop != 1 || call.key == own || call.port == 0 {
                    continue;
                }
                if call.asks {
                    hears.send_to(&answer, from).ok();
                }
                let device = Device { key: call.key, name: crate::pair::shown_name(&call.name), kind: call.kind };
                found(Found { device, at: SocketAddr::new(from.ip(), call.port) });
            }
        })?;
        let finder = Finder { socket, call: question, stop };
        finder.ask().ok();
        Ok(finder)
    }

    /// Calls out to every device on the network. Some networks only let one of the two ways
    /// through, so it's done both ways.
    pub fn ask(&self) -> io::Result<()> {
        let group = self.socket.send_to(&self.call, (GROUP, PORT));
        let everyone = self.socket.send_to(&self.call, (Ipv4Addr::BROADCAST, PORT));
        group.or(everyone).map(drop)
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
