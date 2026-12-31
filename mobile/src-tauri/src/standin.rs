//! A computer in memory that speaks the frames of the protocol
//! (`docs/design-phone.md`, sections 6, 7 and 8), with no socket, no relay
//! and no lookup. The tests of this crate use it, and the mock computer of a
//! debug build ([`crate::mock`]) answers with it.
//!
//! It is a [`Network`] for the client of the shared crate: a dial gives a
//! connection whose other end this module serves. It reads the `Hello` and
//! says `Welcome`, opens the event stream, answers each call with
//! [`Answer`], keeps each control frame, and does a pairing with the secret
//! of its [`PairingText`] (it says "Allow" itself).
//!
//! It is not the bridge of the desktop (issue 2.1): it has no ledger, no
//! lanes and no credit, and it checks no confirmation. The tests that need
//! these rules are the tests of the bridge.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use aichatrooms_remote::client::{
    BoxFuture, Connection, Ending, EndpointError, Network, PairingEndpoint, RecvStream, Route,
    SendStream,
};
use aichatrooms_remote::identity::DeviceKey;
use aichatrooms_remote::pairing::{self, PairFromComputer, PairFromPhone, PairingText};
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, CONTROL_FRAME_MAX, Call, CloseCode, FromComputer, FromPhone,
    PAIR_FRAME_MAX, PROTOCOL, PUSH_FRAME_MAX, Push, REPLY_FRAME_MAX, Reply,
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::sync::{mpsc, watch};

use crate::phone::NetworkMaker;

/// The bytes that a stream holds in memory.
const PIPE: usize = 1 << 20;

/// The relay that the stand-in says.
pub const RELAY: &str = "https://relay.test.invalid";

/// The answer of the computer to one call. `None`: the computer never
/// answers (a change that waits, for example an answer to an approval).
pub type Answer = Arc<dyn Fn(&Call) -> Option<Reply> + Send + Sync>;

/// The public key of a device key.
pub fn public_key(key: &DeviceKey) -> [u8; 32] {
    *iroh::SecretKey::from_bytes(key.secret_bytes())
        .public()
        .as_bytes()
}

/// A stream of the phone that breaks when the connection ends.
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
struct Conn {
    computer: [u8; 32],
    bi: mpsc::UnboundedSender<DuplexStream>,
    uni: tokio::sync::Mutex<mpsc::UnboundedReceiver<DuplexStream>>,
    ending: watch::Sender<Option<Ending>>,
}

impl Conn {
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

    fn ending(&self) -> Option<Ending> {
        self.ending.borrow().clone()
    }
}

impl Connection for Conn {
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

    fn close(&self, _code: u32, _reason: &[u8]) {
        self.end(Ending::Local);
    }
}

/// The state of the computer.
struct Hub {
    text: PairingText,
    computer_name: String,
    app_version: String,
    boot_id: Mutex<String>,
    answer: Mutex<Answer>,
    calls: Mutex<Vec<Call>>,
    control: Mutex<Vec<FromPhone>>,
    paired: Mutex<Vec<[u8; 32]>>,
    events: Mutex<Option<mpsc::UnboundedSender<Push>>>,
    current: Mutex<Option<Arc<Conn>>>,
    online: AtomicBool,
    dials: Mutex<usize>,
    /// When set, the computer waits for it before its answer to a pairing.
    pair_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// When set, the computer waits for it before its answer to an unpair.
    unpair_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl Hub {
    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new connection whose computer side `serve` runs.
    fn connect<F, Fut>(self: &Arc<Self>, serve: F) -> Arc<Conn>
    where
        F: FnOnce(
            Arc<Self>,
            Arc<Conn>,
            mpsc::UnboundedReceiver<DuplexStream>,
            mpsc::UnboundedSender<DuplexStream>,
        ) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (bi_tx, bi_rx) = mpsc::unbounded_channel();
        let (uni_tx, uni_rx) = mpsc::unbounded_channel();
        let (ending, _) = watch::channel(None);
        let conn = Arc::new(Conn {
            computer: self.text.computer,
            bi: bi_tx,
            uni: tokio::sync::Mutex::new(uni_rx),
            ending,
        });
        tokio::spawn(serve(self.clone(), conn.clone(), bi_rx, uni_tx));
        conn
    }
}

/// The computer side of a connection on `aichatrooms/remote/1`.
async fn serve_remote(
    hub: Arc<Hub>,
    conn: Arc<Conn>,
    mut bi: mpsc::UnboundedReceiver<DuplexStream>,
    uni: mpsc::UnboundedSender<DuplexStream>,
) {
    let Some(mut control) = bi.recv().await else {
        return;
    };
    let Ok(FromPhone::Hello { .. }) =
        wire::read_frame::<FromPhone, _>(&mut control, CONTROL_FRAME_MAX).await
    else {
        conn.end(Ending::Closed {
            code: u64::from(CloseCode::BadFrame.code()),
            reason: Vec::new(),
        });
        return;
    };
    let welcome = FromComputer::Welcome {
        protocol: PROTOCOL,
        app_version: hub.app_version.clone(),
        computer_name: hub.computer_name.clone(),
        boot_id: Hub::lock(&hub.boot_id).clone(),
    };
    if wire::write_frame(&mut control, &welcome, CONTROL_FRAME_MAX)
        .await
        .is_err()
    {
        return;
    }
    // The event stream.
    let (phone_half, mut events) = tokio::io::duplex(PIPE);
    if uni.send(phone_half).is_err() {
        return;
    }
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<Push>();
    *Hub::lock(&hub.events) = Some(push_tx);
    *Hub::lock(&hub.current) = Some(conn.clone());
    tokio::spawn(async move {
        while let Some(push) = push_rx.recv().await {
            if wire::write_frame(&mut events, &push, PUSH_FRAME_MAX)
                .await
                .is_err()
            {
                return;
            }
        }
    });
    // The control stream.
    let (mut control_read, mut control_write) = tokio::io::split(control);
    let control_hub = hub.clone();
    tokio::spawn(async move {
        while let Ok(frame) =
            wire::read_frame::<FromPhone, _>(&mut control_read, CONTROL_FRAME_MAX).await
        {
            let unpair = frame == FromPhone::Unpair;
            Hub::lock(&control_hub.control).push(frame);
            if unpair {
                let hold = Hub::lock(&control_hub.unpair_hold).clone();
                if let Some(hold) = hold {
                    hold.notified().await;
                }
                let _ = wire::write_frame(
                    &mut control_write,
                    &FromComputer::Unpaired,
                    CONTROL_FRAME_MAX,
                )
                .await;
            }
        }
    });
    // Each call on its own stream.
    while let Some(mut stream) = bi.recv().await {
        let hub = hub.clone();
        tokio::spawn(async move {
            let Ok(call) = wire::read_frame::<Call, _>(&mut stream, CALL_FRAME_MAX).await else {
                return;
            };
            Hub::lock(&hub.calls).push(call.clone());
            let answer = Hub::lock(&hub.answer).clone();
            match answer(&call) {
                Some(reply) => {
                    let _ = wire::write_frame(&mut stream, &reply, REPLY_FRAME_MAX).await;
                }
                None => {
                    // Keep the stream open with no answer.
                    std::future::pending::<()>().await;
                }
            }
        });
    }
}

/// The computer side of a pairing connection: it checks the secret, sends
/// the challenge, then says "Allow" itself.
async fn serve_pairing(
    hub: Arc<Hub>,
    _conn: Arc<Conn>,
    mut bi: mpsc::UnboundedReceiver<DuplexStream>,
    _uni: mpsc::UnboundedSender<DuplexStream>,
) {
    let Some(mut stream) = bi.recv().await else {
        return;
    };
    let Ok(PairFromPhone::Hello {
        secret, device_key, ..
    }) = wire::read_frame::<PairFromPhone, _>(&mut stream, PAIR_FRAME_MAX).await
    else {
        return;
    };
    if !pairing::secret_matches(&hub.text.secret, &secret) {
        let refused = PairFromComputer::Refused {
            reason: pairing::PairRefusal::WrongCode,
        };
        let _ = wire::write_frame(&mut stream, &refused, PAIR_FRAME_MAX).await;
        return;
    }
    let Ok(device) = pairing::read_device_key(&device_key) else {
        return;
    };
    let nonce = aichatrooms_remote::hex::encode(&[7u8; pairing::NONCE_BYTES]);
    if wire::write_frame(
        &mut stream,
        &PairFromComputer::Challenge { nonce },
        PAIR_FRAME_MAX,
    )
    .await
    .is_err()
    {
        return;
    }
    let hold = Hub::lock(&hub.pair_hold).clone();
    if let Some(hold) = hold {
        hold.notified().await;
    }
    Hub::lock(&hub.paired).push(device);
    let paired = PairFromComputer::Paired {
        computer_name: hub.computer_name.clone(),
    };
    let _ = wire::write_frame(&mut stream, &paired, PAIR_FRAME_MAX).await;
}

/// The computer in memory.
#[derive(Clone)]
pub struct StandIn {
    hub: Arc<Hub>,
}

impl StandIn {
    /// A computer with the key `computer`, the name `computer_name` and the
    /// app version `app_version`. Each call gets `Done` with `null` until
    /// [`StandIn::answer_with`].
    pub fn new(computer: [u8; 32], computer_name: &str, app_version: &str) -> Self {
        let text = PairingText {
            computer,
            secret: [0x5a; pairing::SECRET_BYTES],
            relay: Some(RELAY.to_owned()),
            computer_name: Some(computer_name.to_owned()),
        };
        let answer: Answer = Arc::new(|_| {
            Some(Reply::Done {
                value: serde_json::Value::Null,
            })
        });
        Self {
            hub: Arc::new(Hub {
                text,
                computer_name: computer_name.to_owned(),
                app_version: app_version.to_owned(),
                boot_id: Mutex::new("boot-1".to_owned()),
                answer: Mutex::new(answer),
                calls: Mutex::new(Vec::new()),
                control: Mutex::new(Vec::new()),
                paired: Mutex::new(Vec::new()),
                events: Mutex::new(None),
                current: Mutex::new(None),
                online: AtomicBool::new(true),
                dials: Mutex::new(0),
                pair_hold: Mutex::new(None),
                unpair_hold: Mutex::new(None),
            }),
        }
    }

    /// The pairing text of this computer (its QR code).
    pub fn pairing_text(&self) -> String {
        self.hub.text.to_text()
    }

    /// The key of this computer.
    pub fn key(&self) -> [u8; 32] {
        self.hub.text.computer
    }

    /// The computer answers each call with `answer`.
    pub fn answer_with(&self, answer: Answer) {
        *Hub::lock(&self.hub.answer) = answer;
    }

    /// The computer holds its answer to each pairing until the returned
    /// signal (`notify_one`).
    pub fn hold_pairing(&self) -> Arc<tokio::sync::Notify> {
        let hold = Arc::new(tokio::sync::Notify::new());
        *Hub::lock(&self.hub.pair_hold) = Some(hold.clone());
        hold
    }

    /// The computer holds its answer to each unpair until the returned
    /// signal (`notify_one`).
    pub fn hold_unpair(&self) -> Arc<tokio::sync::Notify> {
        let hold = Arc::new(tokio::sync::Notify::new());
        *Hub::lock(&self.hub.unpair_hold) = Some(hold.clone());
        hold
    }

    /// The computer takes the phone with this device key without a pairing.
    pub fn pair_device(&self, device: [u8; 32]) {
        Hub::lock(&self.hub.paired).push(device);
    }

    /// Each call that reached the computer, in order.
    pub fn calls(&self) -> Vec<Call> {
        Hub::lock(&self.hub.calls).clone()
    }

    /// Each control frame of the phone after its `Hello`.
    pub fn control(&self) -> Vec<FromPhone> {
        Hub::lock(&self.hub.control).clone()
    }

    /// The count of dials so far.
    pub fn dials(&self) -> usize {
        *Hub::lock(&self.hub.dials)
    }

    /// Sends a frame on the event stream of the open connection. `false`
    /// with no connection.
    pub fn push(&self, push: Push) -> bool {
        Hub::lock(&self.hub.events)
            .as_ref()
            .is_some_and(|events| events.send(push).is_ok())
    }

    /// The app on the computer restarts: the next `Welcome` has a new boot ID.
    pub fn restart(&self, boot_id: &str) {
        *Hub::lock(&self.hub.boot_id) = boot_id.to_owned();
        self.lose();
    }

    /// The open connection breaks with no close code.
    pub fn lose(&self) {
        if let Some(conn) = Hub::lock(&self.hub.current).take() {
            conn.end(Ending::Lost);
        }
        *Hub::lock(&self.hub.events) = None;
    }

    pub fn set_online(&self, online: bool) {
        self.hub.online.store(online, Ordering::SeqCst);
    }

    /// The network of the phone with the public device key `device`.
    pub fn network(&self, device: [u8; 32]) -> Arc<dyn Network> {
        Arc::new(PhoneNet {
            hub: self.hub.clone(),
            device,
        })
    }
}

impl NetworkMaker for StandIn {
    fn make<'a>(&'a self, key: &'a DeviceKey) -> BoxFuture<'a, Result<Arc<dyn Network>, String>> {
        let net = self.network(public_key(key));
        Box::pin(async move { Ok(net) })
    }
}

/// The network of one phone toward the stand-in.
struct PhoneNet {
    hub: Arc<Hub>,
    device: [u8; 32],
}

impl Network for PhoneNet {
    fn device_key(&self) -> [u8; 32] {
        self.device
    }

    fn online(&self) -> bool {
        self.hub.online.load(Ordering::SeqCst)
    }

    fn dial(
        &self,
        computer: [u8; 32],
        _route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        *Hub::lock(&self.hub.dials) += 1;
        let result = if computer != self.hub.text.computer || !self.online() {
            Err(Ending::Lost)
        } else if !Hub::lock(&self.hub.paired).contains(&self.device) {
            Err(Ending::Closed {
                code: u64::from(CloseCode::NotPaired.code()),
                reason: Vec::new(),
            })
        } else {
            Ok(self.hub.connect(serve_remote) as Arc<dyn Connection>)
        };
        Box::pin(async move { result })
    }

    fn pairing_endpoint(
        &self,
        _pairing_key: &iroh::SecretKey,
    ) -> BoxFuture<'_, Result<Box<dyn PairingEndpoint>, EndpointError>> {
        let endpoint = Pairing {
            hub: self.hub.clone(),
        };
        Box::pin(async move { Ok(Box::new(endpoint) as Box<dyn PairingEndpoint>) })
    }

    fn network_changed(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Pairing {
    hub: Arc<Hub>,
}

impl PairingEndpoint for Pairing {
    fn connect(
        &self,
        computer: [u8; 32],
        _route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        let result = if computer == self.hub.text.computer {
            Ok(self.hub.connect(serve_pairing) as Arc<dyn Connection>)
        } else {
            Err(Ending::Lost)
        };
        Box::pin(async move { result })
    }

    fn shut(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}
