//! A stand-in computer for the tests of the client (issue 1.2): a
//! [`Network`] in memory, with no socket, no relay and no lookup. Each dial
//! follows a plan of the test. The computer side of a connection is a
//! [`ComputerConn`] that the test drives. The time is a `ManualClock`, so no
//! test waits real seconds.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "Each test binary uses a part of the helpers, and a helper fails a test with a panic."
)]

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use aichatrooms_remote::client::{
    BoxFuture, Connection, Ending, EndpointError, Network, PairingEndpoint, RecvStream, Route,
    SendStream,
};
use aichatrooms_remote::identity::{self, MemoryStore};
use aichatrooms_remote::wire::{self, CONTROL_FRAME_MAX, FromComputer, FromPhone, PROTOCOL};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::sync::{mpsc, watch};

/// The app version of the phone in the tests.
pub const PHONE_APP: &str = "0.2.0";
/// The app version of the computer in the tests: the same minor version.
pub const COMPUTER_APP: &str = "0.2.3";
/// The relay that the stand-in says.
pub const RELAY: &str = "https://relay.test.invalid";
/// The key of the stand-in computer.
pub const COMPUTER: [u8; 32] = [7; 32];

/// The bytes that a stream holds in memory.
const PIPE: usize = 1 << 20;

/// A guard for a test that is wrong: real time, only when a step never
/// comes. A test that passes never waits for it.
pub async fn guard<T>(what: &str, work: impl Future<Output = T>) -> T {
    match tokio::time::timeout(Duration::from_secs(20), work).await {
        Ok(out) => out,
        Err(_) => panic!("the step did not come: {what}"),
    }
}

/// Gives the other tasks turns, with no real time.
pub async fn turns(count: usize) {
    for _ in 0..count {
        tokio::task::yield_now().await;
    }
}

/// The device key of a phone, made in a store in memory as the phone app
/// makes it, and its public key.
pub fn device_key() -> (MemoryStore, [u8; 32]) {
    let store = MemoryStore::new();
    let (key, made) = identity::load_or_make_device_key(&store).unwrap();
    assert!(made);
    let public = *iroh::SecretKey::from_bytes(key.secret_bytes())
        .public()
        .as_bytes();
    (store, public)
}

/// What one dial does.
#[derive(Clone, Debug)]
pub enum Plan {
    /// The computer accepts: the test gets a [`ComputerConn`].
    Accept,
    /// The dial fails with this ending.
    Fail(Ending),
    /// The dial never ends: the time limit of the phone ends it.
    Hang,
    /// The dial waits until the test notifies, then the computer accepts.
    Held(Arc<tokio::sync::Notify>),
    /// The computer accepts, and the connection proves this other key.
    AcceptAs([u8; 32]),
}

/// A stream of the phone that breaks when the connection ends, as a stream
/// of QUIC does.
struct PhoneStream<T> {
    inner: T,
    ended: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl<T> PhoneStream<T> {
    fn new(inner: T, ending: &watch::Sender<Option<Ending>>) -> Self {
        let mut ending = ending.subscribe();
        Self {
            inner,
            ended: Box::pin(async move {
                let _ = ending.wait_for(Option::is_some).await;
            }),
        }
    }

    fn broken(&mut self, cx: &mut Context<'_>) -> bool {
        self.ended.as_mut().poll(cx).is_ready()
    }
}

fn aborted() -> io::Error {
    io::Error::from(io::ErrorKind::ConnectionAborted)
}

impl<T: AsyncRead + Unpin> AsyncRead for PhoneStream<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.broken(cx) {
            return Poll::Ready(Err(aborted()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for PhoneStream<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.broken(cx) {
            return Poll::Ready(Err(aborted()));
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// One connection in memory.
pub struct FakeConn {
    computer: [u8; 32],
    /// The key that the phone dialled with.
    pub phone_key: [u8; 32],
    pub alpn: &'static [u8],
    pub route: Route,
    bi: mpsc::UnboundedSender<DuplexStream>,
    uni: tokio::sync::Mutex<mpsc::UnboundedReceiver<DuplexStream>>,
    ending: watch::Sender<Option<Ending>>,
    /// The code and the reason of a close by the phone.
    pub closed_by_phone: Mutex<Option<(u32, Vec<u8>)>>,
}

impl FakeConn {
    fn end(&self, ending: Ending) {
        self.ending.send_if_modified(|now| {
            if now.is_none() {
                *now = Some(ending);
                true
            } else {
                false
            }
        });
    }

    /// How the connection ended, if it did.
    pub fn ending(&self) -> Option<Ending> {
        self.ending.borrow().clone()
    }

    /// The close code of the phone, if the phone closed it.
    pub fn phone_code(&self) -> Option<u32> {
        self.closed_by_phone
            .lock()
            .unwrap()
            .as_ref()
            .map(|(code, _)| *code)
    }
}

impl Connection for FakeConn {
    fn computer(&self) -> [u8; 32] {
        self.computer
    }

    fn relayed(&self) -> bool {
        true
    }

    fn relay(&self) -> Option<String> {
        Some(RELAY.to_owned())
    }

    fn open_bi(&self) -> BoxFuture<'_, Result<(SendStream, RecvStream), Ending>> {
        Box::pin(async move {
            if let Some(ending) = self.ending() {
                return Err(ending);
            }
            let (phone, computer) = tokio::io::duplex(PIPE);
            self.bi.send(computer).map_err(|_| Ending::Lost)?;
            let (read, write) = tokio::io::split(phone);
            Ok((
                Box::new(PhoneStream::new(write, &self.ending)) as SendStream,
                Box::new(PhoneStream::new(read, &self.ending)) as RecvStream,
            ))
        })
    }

    fn accept_uni(&self) -> BoxFuture<'_, Result<RecvStream, Ending>> {
        Box::pin(async move {
            let mut uni = self.uni.lock().await;
            let mut ending = self.ending.subscribe();
            tokio::select! {
                stream = uni.recv() => match stream {
                    Some(stream) => Ok(Box::new(PhoneStream::new(stream, &self.ending)) as RecvStream),
                    None => Err(Ending::Lost),
                },
                _ = ending.wait_for(Option::is_some) => Err(self.ending().unwrap_or(Ending::Lost)),
            }
        })
    }

    fn closed(&self) -> BoxFuture<'_, Ending> {
        let mut ending = self.ending.subscribe();
        Box::pin(async move {
            let _ = ending.wait_for(Option::is_some).await;
            self.ending().unwrap_or(Ending::Lost)
        })
    }

    fn close(&self, code: u32, reason: &[u8]) {
        let mut closed = self.closed_by_phone.lock().unwrap();
        if closed.is_none() && self.ending().is_none() {
            *closed = Some((code, reason.to_vec()));
        }
        drop(closed);
        self.end(Ending::Local);
    }
}

/// The computer side of one connection.
pub struct ComputerConn {
    pub conn: Arc<FakeConn>,
    bi: mpsc::UnboundedReceiver<DuplexStream>,
    uni: mpsc::UnboundedSender<DuplexStream>,
}

impl ComputerConn {
    /// The next stream that the phone opened.
    pub async fn accept_bi(&mut self) -> DuplexStream {
        guard("a stream of the phone", self.bi.recv())
            .await
            .expect("the phone opened a stream")
    }

    /// A stream that the phone opened, if one waits now.
    pub fn try_accept_bi(&mut self) -> Option<DuplexStream> {
        self.bi.try_recv().ok()
    }

    /// The event stream to the phone.
    pub fn open_uni(&self) -> DuplexStream {
        let (phone, computer) = tokio::io::duplex(PIPE);
        self.uni.send(phone).unwrap();
        computer
    }

    /// The computer closes the connection with a code.
    pub fn close(&self, code: u64, reason: &[u8]) {
        self.conn.end(Ending::Closed {
            code,
            reason: reason.to_vec(),
        });
    }

    /// The connection breaks with no close code.
    pub fn lose(&self) {
        self.conn.end(Ending::Lost);
    }

    /// Reads the `Hello` and answers with a `Welcome` of `boot_id`. Gives the
    /// control stream and the event stream.
    pub async fn welcome(&mut self, boot_id: &str) -> (DuplexStream, DuplexStream) {
        self.welcome_as(boot_id, COMPUTER_APP).await
    }

    /// [`ComputerConn::welcome`] from a computer with the app version
    /// `app_version`.
    pub async fn welcome_as(
        &mut self,
        boot_id: &str,
        app_version: &str,
    ) -> (DuplexStream, DuplexStream) {
        let mut control = self.accept_bi().await;
        let hello: FromPhone = read(&mut control, CONTROL_FRAME_MAX).await;
        assert_eq!(
            hello,
            FromPhone::Hello {
                protocol: PROTOCOL,
                app_version: PHONE_APP.to_owned()
            }
        );
        write(
            &mut control,
            &FromComputer::Welcome {
                protocol: PROTOCOL,
                app_version: app_version.to_owned(),
                computer_name: "Desk".to_owned(),
                boot_id: boot_id.to_owned(),
            },
            CONTROL_FRAME_MAX,
        )
        .await;
        let events = self.open_uni();
        (control, events)
    }
}

/// Reads one frame, or fails the test.
pub async fn read<T: DeserializeOwned>(stream: &mut DuplexStream, max: usize) -> T {
    guard("a frame", wire::read_frame(stream, max))
        .await
        .expect("a frame")
}

/// Writes one frame, or fails the test.
pub async fn write<T: Serialize>(stream: &mut DuplexStream, frame: &T, max: usize) {
    wire::write_frame(stream, frame, max)
        .await
        .expect("the frame is written");
}

/// What the stand-in knows of one pairing endpoint.
pub struct PairingRecord {
    /// The public key of the key that the endpoint has.
    pub public_key: [u8; 32],
    /// The endpoint was closed.
    pub shut: AtomicBool,
}

struct Hub {
    device: [u8; 32],
    online: AtomicBool,
    plans: Mutex<VecDeque<Plan>>,
    routes: Mutex<Vec<Route>>,
    conns: Mutex<Vec<Weak<FakeConn>>>,
    accepted: mpsc::UnboundedSender<ComputerConn>,
    pairings: Mutex<Vec<Arc<PairingRecord>>>,
    network_changes: Mutex<usize>,
}

impl Hub {
    /// The computer accepts a connection that proves `computer`.
    fn accept(
        &self,
        computer: [u8; 32],
        route: Route,
        phone_key: [u8; 32],
        alpn: &'static [u8],
    ) -> Arc<dyn Connection> {
        let (bi_tx, bi_rx) = mpsc::unbounded_channel();
        let (uni_tx, uni_rx) = mpsc::unbounded_channel();
        let (ending, _) = watch::channel(None);
        let conn = Arc::new(FakeConn {
            computer,
            phone_key,
            alpn,
            route,
            bi: bi_tx,
            uni: tokio::sync::Mutex::new(uni_rx),
            ending,
            closed_by_phone: Mutex::new(None),
        });
        self.conns.lock().unwrap().push(Arc::downgrade(&conn));
        let _ = self.accepted.send(ComputerConn {
            conn: conn.clone(),
            bi: bi_rx,
            uni: uni_tx,
        });
        conn
    }

    fn dial(
        self: &Arc<Self>,
        computer: [u8; 32],
        route: Route,
        phone_key: [u8; 32],
        alpn: &'static [u8],
    ) -> BoxFuture<'static, Result<Arc<dyn Connection>, Ending>> {
        self.routes.lock().unwrap().push(route.clone());
        let plan = self.plans.lock().unwrap().pop_front().unwrap_or(Plan::Hang);
        match plan {
            Plan::Hang => Box::pin(std::future::pending()),
            Plan::Fail(ending) => Box::pin(async move { Err(ending) }),
            Plan::Accept => {
                let conn = self.accept(computer, route, phone_key, alpn);
                Box::pin(async move { Ok(conn) })
            }
            Plan::AcceptAs(other) => {
                let conn = self.accept(other, route, phone_key, alpn);
                Box::pin(async move { Ok(conn) })
            }
            Plan::Held(go) => {
                let hub = self.clone();
                Box::pin(async move {
                    go.notified().await;
                    Ok(hub.accept(computer, route, phone_key, alpn))
                })
            }
        }
    }
}

/// The network of the phone in memory, with the stand-in computer.
#[derive(Clone)]
pub struct StandIn {
    hub: Arc<Hub>,
}

/// The test side of the stand-in: each connection that the computer
/// accepted.
pub struct Accepted(mpsc::UnboundedReceiver<ComputerConn>);

impl Accepted {
    /// The next connection that the computer accepted.
    pub async fn next(&mut self) -> ComputerConn {
        guard("a connection", self.0.recv())
            .await
            .expect("a connection")
    }

    /// A connection that waits now, if one does.
    pub fn try_next(&mut self) -> Option<ComputerConn> {
        self.0.try_recv().ok()
    }
}

impl StandIn {
    /// A stand-in for a phone with the device key `device`.
    pub fn new(device: [u8; 32]) -> (Self, Accepted) {
        let (accepted, receiver) = mpsc::unbounded_channel();
        let hub = Hub {
            device,
            online: AtomicBool::new(true),
            plans: Mutex::new(VecDeque::new()),
            routes: Mutex::new(Vec::new()),
            conns: Mutex::new(Vec::new()),
            accepted,
            pairings: Mutex::new(Vec::new()),
            network_changes: Mutex::new(0),
        };
        (Self { hub: Arc::new(hub) }, Accepted(receiver))
    }

    /// The next dials do this, in order. With no plan, a dial hangs.
    pub fn plan(&self, plans: impl IntoIterator<Item = Plan>) {
        self.hub.plans.lock().unwrap().extend(plans);
    }

    /// The route of each dial so far.
    pub fn routes(&self) -> Vec<Route> {
        self.hub.routes.lock().unwrap().clone()
    }

    pub fn set_online(&self, online: bool) {
        self.hub.online.store(online, Ordering::SeqCst);
    }

    /// The connections that something still holds.
    pub fn live_connections(&self) -> usize {
        self.hub
            .conns
            .lock()
            .unwrap()
            .iter()
            .filter(|conn| conn.strong_count() > 0)
            .count()
    }

    /// Each pairing endpoint so far.
    pub fn pairings(&self) -> Vec<Arc<PairingRecord>> {
        self.hub.pairings.lock().unwrap().clone()
    }
}

impl Network for StandIn {
    fn device_key(&self) -> [u8; 32] {
        self.hub.device
    }

    fn online(&self) -> bool {
        self.hub.online.load(Ordering::SeqCst)
    }

    fn dial(
        &self,
        computer: [u8; 32],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        self.hub
            .dial(computer, route, self.hub.device, wire::REMOTE_ALPN)
    }

    fn pairing_endpoint(
        &self,
        pairing_key: &iroh::SecretKey,
    ) -> BoxFuture<'_, Result<Box<dyn PairingEndpoint>, EndpointError>> {
        let record = Arc::new(PairingRecord {
            public_key: *pairing_key.public().as_bytes(),
            shut: AtomicBool::new(false),
        });
        self.hub.pairings.lock().unwrap().push(record.clone());
        let endpoint = FakePairingEndpoint {
            hub: self.hub.clone(),
            record,
        };
        Box::pin(async move { Ok(Box::new(endpoint) as Box<dyn PairingEndpoint>) })
    }

    fn network_changed(&self) -> BoxFuture<'_, ()> {
        *self.hub.network_changes.lock().unwrap() += 1;
        Box::pin(async {})
    }
}

struct FakePairingEndpoint {
    hub: Arc<Hub>,
    record: Arc<PairingRecord>,
}

impl PairingEndpoint for FakePairingEndpoint {
    fn connect(
        &self,
        computer: [u8; 32],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        assert!(
            !self.record.shut.load(Ordering::SeqCst),
            "a dial on a closed pairing endpoint"
        );
        self.hub
            .dial(computer, route, self.record.public_key, wire::PAIR_ALPN)
    }

    fn shut(self: Box<Self>) -> BoxFuture<'static, ()> {
        self.record.shut.store(true, Ordering::SeqCst);
        Box::pin(async {})
    }
}
