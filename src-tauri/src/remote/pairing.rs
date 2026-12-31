//! The pairing code, its pairing window and the pairing session
//! (`docs/design-phone.md`, sections 8.1 to 8.3 and 8.5).
//!
//! - [`Window`]: the live code. The core makes a random secret of 32 bytes;
//!   the pairing key is `iroh::SecretKey::from_bytes` of the one derivation
//!   of the shared crate (`aichatrooms_remote::pairing::pairing_key_seed`).
//!   The secret and the public pairing key live only in this struct, in
//!   memory; the secret pairing key is not kept at all. `Debug` shows
//!   neither. Nothing writes them to `remote.json`, to the key store or to
//!   a log.
//! - **The pairing window** runs from the start of the code until the first
//!   of: the user answers the panel, the user closes the page or selects
//!   "Cancel", or the 5 minutes end. In it, the filter accepts one unknown
//!   key: the pairing key ([`Window::filter_key`]).
//! - [`session`]: the handler of `aichatrooms/pair/1`. The caller already
//!   checked that `Connection::remote_id()` is the pairing key of the
//!   current pairing window. The first session uses the code (each try,
//!   right or wrong); each later session in the window gets "already used".

use std::sync::Arc;
use std::time::Duration;

use aichatrooms_remote::hex;
use aichatrooms_remote::pairing::{
    MAX_PHONES, NONCE_BYTES, PairFromComputer, PairFromPhone, PairRefusal, PairingText,
    SECRET_BYTES, clean_name, device_key_is_allowed, pairing_key_seed, random_bytes,
    read_device_key, secret_matches, short_key, six_digits,
};
use aichatrooms_remote::view::{LivePairing, PairingStep, Reason};
use aichatrooms_remote::wire::{
    PAIR_FRAME_MAX, app_version_side, protocol_in_use, read_frame, write_frame,
};
use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use iroh::{PublicKey, SecretKey};
use zeroize::{Zeroize as _, Zeroizing};

use super::Service;
use super::notices::{Answer, LATE_ALLOW};

/// The name of a phone whose name is empty after the clean-up.
pub const NAMELESS_PHONE: &str = "Phone";

/// How long a session waits for the phone to read the last frame before it
/// closes the connection.
pub const LAST_FRAME_WAIT: Duration = Duration::from_secs(2);

/// The close code of a pairing connection at its end (an application
/// close; the frames already said why).
const PAIR_DONE: u32 = 0;

/// The live code and its pairing window.
pub struct Window {
    /// Each new code, and each end, raises the generation of the service.
    pub generation: u64,
    /// Zeroed at the end of the pairing window and at the drop.
    secret: [u8; SECRET_BYTES],
    /// `None` after the end of the pairing window.
    key: Option<PublicKey>,
    text: String,
    pub ends_at: i64,
    /// A session used the code.
    pub used: bool,
    /// The pairing window is open: the filter accepts the pairing key.
    pub active: bool,
    pub step: PairingStep,
}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Window")
            .field("generation", &self.generation)
            .field("ends_at", &self.ends_at)
            .field("used", &self.used)
            .field("active", &self.active)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl Window {
    /// A new code for the computer `computer`.
    ///
    /// # Errors
    ///
    /// A text for the log when the random source of the OS fails.
    pub fn new(
        generation: u64,
        computer: &PublicKey,
        relay: Option<String>,
        computer_name: &str,
        ends_at: i64,
    ) -> Result<Self, String> {
        let secret = random_bytes::<SECRET_BYTES>().map_err(|error| error.to_string())?;
        let seed = pairing_key_seed(&secret).map_err(|error| error.to_string())?;
        // The secret pairing key is not kept: the computer needs only its
        // public key, to compare it with the key that a handshake proved.
        let key = SecretKey::from_bytes(seed.bytes()).public();
        let text = PairingText {
            computer: *computer.as_bytes(),
            secret,
            relay,
            computer_name: Some(computer_name.to_owned()),
        }
        .to_text();
        Ok(Self {
            generation,
            secret,
            key: Some(key),
            text,
            ends_at,
            used: false,
            active: true,
            step: PairingStep::ShowCode,
        })
    }

    /// The key that the filter accepts while the pairing window is open.
    pub fn filter_key(&self) -> Option<PublicKey> {
        self.key.filter(|_| self.active)
    }

    /// `true` when `key` is the pairing key of this open pairing window.
    pub fn is_key(&self, key: &PublicKey) -> bool {
        self.active && self.key.as_ref() == Some(key)
    }

    /// Ends the pairing window with `step`. The secret, the public pairing
    /// key and the text of the code go away (section 8.1: memory only, for
    /// the life of the code).
    pub fn end(&mut self, step: PairingStep) {
        self.active = false;
        self.step = step;
        self.secret.zeroize();
        self.key = None;
        self.text.zeroize();
    }

    /// The live pairing for the page. After the end, the text is empty.
    pub fn view(&self) -> LivePairing {
        LivePairing {
            text: self.text.clone(),
            ends_at: self.ends_at,
            step: self.step.clone(),
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.secret.zeroize();
        self.text.zeroize();
    }
}

/// What the start of a session found in the window.
enum Start {
    Refuse(PairRefusal),
    Go {
        generation: u64,
        secret: Zeroizing<[u8; SECRET_BYTES]>,
        pairing: [u8; 32],
    },
}

/// The handler of one session on `aichatrooms/pair/1`. `connection` proved
/// the pairing key of the current pairing window.
pub async fn session(inner: Arc<Service>, connection: Connection) {
    let limit = inner.limits().hello;
    let streams = tokio::time::timeout(limit, connection.accept_bi()).await;
    let Ok(Ok((mut send, mut recv))) = streams else {
        connection.close(VarInt::from_u32(PAIR_DONE), b"");
        return;
    };
    let start = inner.with_state(|st| match st.pairing.as_mut() {
        Some(window) if window.is_key(&connection.remote_id()) => match window.key {
            Some(_) if window.used => Start::Refuse(PairRefusal::CodeUsed),
            Some(key) => {
                window.used = true;
                Start::Go {
                    generation: window.generation,
                    secret: Zeroizing::new(window.secret),
                    pairing: *key.as_bytes(),
                }
            }
            None => Start::Refuse(PairRefusal::NoCode),
        },
        _ => Start::Refuse(PairRefusal::NoCode),
    });
    let (generation, secret, pairing) = match start {
        Start::Refuse(reason) => {
            refuse(&connection, &mut send, reason).await;
            return;
        }
        Start::Go {
            generation,
            secret,
            pairing,
        } => (generation, secret, pairing),
    };
    let outcome = run(
        &inner,
        &connection,
        &mut send,
        &mut recv,
        generation,
        &secret,
        &pairing,
    )
    .await;
    if let Some(step) = outcome {
        inner.end_pairing_if(generation, step);
    }
    finish(&connection, &mut send).await;
}

/// The steps of a session after it used the code. Returns the step that
/// ends the pairing window, or `None` when the window stays open.
async fn run(
    inner: &Arc<Service>,
    connection: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    generation: u64,
    secret: &[u8; SECRET_BYTES],
    pairing: &[u8; 32],
) -> Option<PairingStep> {
    let hello = tokio::time::timeout(
        inner.limits().hello,
        read_frame::<PairFromPhone, _>(recv, PAIR_FRAME_MAX),
    )
    .await;
    let Ok(Ok(PairFromPhone::Hello {
        secret: given,
        phone_name,
        device_key,
        protocol,
        app_version,
    })) = hello
    else {
        tracing::info!("a pairing session sent no valid first frame; the code is used");
        return None;
    };
    if let Some(side) = version_side(protocol, &app_version, inner.app_version()) {
        reply(
            send,
            &PairFromComputer::Refused {
                reason: PairRefusal::Version { side },
            },
        )
        .await;
        inner.set_pairing_step(
            generation,
            PairingStep::Ended {
                reason: Reason::Version { side },
            },
        );
        return None;
    }
    if !secret_matches(secret, &given) {
        tracing::info!("a pairing session sent a wrong code; the code is used");
        reply(
            send,
            &PairFromComputer::Refused {
                reason: PairRefusal::WrongCode,
            },
        )
        .await;
        inner.set_pairing_step(
            generation,
            PairingStep::Ended {
                reason: Reason::WrongCode,
            },
        );
        return None;
    }
    let computer = inner.computer_key();
    let device = match read_device_key(&device_key) {
        // Issue #599: a key whose short key another paired phone has is
        // refused too, so that a short key always names one phone.
        Ok(device)
            if computer.is_some_and(|computer| {
                device_key_is_allowed(&device, pairing, computer.as_bytes())
            }) && !inner.short_key_taken(&device) =>
        {
            device
        }
        _ => {
            tracing::info!("a pairing session sent a device key that is not allowed");
            reply(
                send,
                &PairFromComputer::Refused {
                    reason: PairRefusal::BadDeviceKey,
                },
            )
            .await;
            inner.set_pairing_step(
                generation,
                PairingStep::Ended {
                    reason: Reason::BadDeviceKey,
                },
            );
            return None;
        }
    };
    if inner.phone_count_without(&device) >= MAX_PHONES {
        reply(
            send,
            &PairFromComputer::Refused {
                reason: PairRefusal::TooManyPhones,
            },
        )
        .await;
        inner.set_pairing_step(
            generation,
            PairingStep::Ended {
                reason: Reason::TooManyPhones,
            },
        );
        return None;
    }
    let name = clean_name(&phone_name).unwrap_or_else(|| NAMELESS_PHONE.to_owned());
    let Ok(nonce) = random_bytes::<NONCE_BYTES>() else {
        return None;
    };
    let computer = computer.map(|key| *key.as_bytes()).unwrap_or_default();
    let digits = six_digits(&computer, &device, &nonce);
    if !reply(
        send,
        &PairFromComputer::Challenge {
            nonce: hex::encode(&nonce),
        },
    )
    .await
    {
        return None;
    }
    inner.set_pairing_step(
        generation,
        PairingStep::Asking {
            phone_name: name.clone(),
            digits: digits.clone(),
        },
    );

    // The panel of the OS (section 8.2). It cannot be closed by the core:
    // when the phone goes away or the window ends first, a late "Allow"
    // does nothing, and a second panel says so.
    let Some(os) = inner.os() else {
        tracing::warn!("the pairing question cannot be shown; the phone is not paired");
        reply(send, &PairFromComputer::Declined).await;
        return Some(PairingStep::Ended {
            reason: Reason::Declined,
        });
    };
    let ask_os = Arc::clone(&os);
    let (ask_name, ask_digits) = (name.clone(), digits.clone());
    let mut answer =
        tokio::task::spawn_blocking(move || ask_os.ask_pairing(&ask_name, &ask_digits));
    let mut ends = inner.pairing_changes();
    let answered = loop {
        tokio::select! {
            result = &mut answer => break Some(result.unwrap_or(Answer::DoNotAllow)),
            _ = connection.closed() => break None,
            changed = ends.changed() => {
                if changed.is_err() || !inner.pairing_is(generation) {
                    break None;
                }
            }
        }
    };
    let Some(answered) = answered else {
        if !inner.pairing_is(generation) {
            reply(
                send,
                &PairFromComputer::Refused {
                    reason: PairRefusal::NoCode,
                },
            )
            .await;
        }
        // The phone or the window is gone first. Wait for the answer in a
        // task of its own: a late "Allow" pairs nothing.
        let late = Arc::clone(inner);
        tokio::spawn(async move {
            let answered = answer.await.unwrap_or(Answer::DoNotAllow);
            if answered == Answer::Allow {
                let tell = Arc::clone(&os);
                let _ = tokio::task::spawn_blocking(move || tell.tell(LATE_ALLOW)).await;
            }
            late.end_pairing_if(
                generation,
                PairingStep::Ended {
                    reason: Reason::NoCode,
                },
            );
        });
        return None;
    };
    if answered == Answer::DoNotAllow || !inner.pairing_is(generation) {
        reply(send, &PairFromComputer::Declined).await;
        return Some(PairingStep::Ended {
            reason: Reason::Declined,
        });
    }
    match inner.add_phone(&device, &name).await {
        Ok(()) => {
            tracing::info!(phone = %short_key(&device), "a phone was paired");
            reply(
                send,
                &PairFromComputer::Paired {
                    computer_name: inner.computer_name().to_owned(),
                },
            )
            .await;
            Some(PairingStep::Paired { phone_name: name })
        }
        Err(reason) => {
            reply(send, &PairFromComputer::Declined).await;
            Some(PairingStep::Ended { reason })
        }
    }
}

/// The side that must update, or `None` when the versions fit (section
/// 7.5). A version that cannot be read is the phone's.
fn version_side(
    protocol: u32,
    phone_version: &str,
    computer_version: &str,
) -> Option<aichatrooms_remote::view::UpdateSide> {
    if let Err(side) = protocol_in_use(protocol) {
        return Some(side);
    }
    match app_version_side(phone_version, computer_version) {
        Ok(side) => side,
        Err(_) => Some(aichatrooms_remote::view::UpdateSide::Phone),
    }
}

async fn reply(send: &mut SendStream, frame: &PairFromComputer) -> bool {
    write_frame(send, frame, PAIR_FRAME_MAX).await.is_ok()
}

async fn refuse(connection: &Connection, send: &mut SendStream, reason: PairRefusal) {
    reply(send, &PairFromComputer::Refused { reason }).await;
    finish(connection, send).await;
}

/// Ends the stream, gives the phone [`LAST_FRAME_WAIT`] to read it, then
/// closes the connection.
async fn finish(connection: &Connection, send: &mut SendStream) {
    let _ = send.finish();
    let _ = tokio::time::timeout(LAST_FRAME_WAIT, connection.closed()).await;
    connection.close(VarInt::from_u32(PAIR_DONE), b"");
}

/// The phone side of the tests: raw frames on a raw endpoint. The real
/// client is issue 1.2 (`aichatrooms_remote::client`); these helpers send
/// also what a real phone never sends.
#[cfg(any(test, feature = "test-support"))]
pub mod test_phone {
    use std::time::Duration;

    use aichatrooms_remote::pairing::{
        PairFromComputer, PairFromPhone, PairingText, pairing_key_seed,
    };
    use aichatrooms_remote::wire::{
        CONTROL_FRAME_MAX, FromComputer, FromPhone, PAIR_ALPN, PAIR_FRAME_MAX, PROTOCOL,
        REMOTE_ALPN, read_frame, write_frame,
    };
    use iroh::endpoint::{
        ConnectError, ConnectingError, Connection, ConnectionError, RecvStream, SendStream, VarInt,
    };
    use iroh::{Endpoint, EndpointAddr, SecretKey};

    /// The pairing key of a pairing text, by the one derivation.
    ///
    /// # Errors
    ///
    /// A text when the pairing text does not read.
    pub fn pairing_key(text: &str) -> Result<SecretKey, String> {
        let text = PairingText::parse(text).map_err(|error| format!("{error:?}"))?;
        let seed = pairing_key_seed(&text.secret).map_err(|error| format!("{error:?}"))?;
        Ok(SecretKey::from_bytes(seed.bytes()))
    }

    /// The hex of the secret of a pairing text.
    ///
    /// # Errors
    ///
    /// A text when the pairing text does not read.
    pub fn secret_hex(text: &str) -> Result<String, String> {
        let text = PairingText::parse(text).map_err(|error| format!("{error:?}"))?;
        Ok(aichatrooms_remote::hex::encode(&text.secret))
    }

    /// A `Hello` of a pairing.
    pub fn hello(
        secret: &str,
        phone_name: &str,
        device_key: &str,
        app_version: &str,
    ) -> PairFromPhone {
        PairFromPhone::Hello {
            secret: secret.to_owned(),
            phone_name: phone_name.to_owned(),
            device_key: device_key.to_owned(),
            protocol: PROTOCOL,
            app_version: app_version.to_owned(),
        }
    }

    /// An open pairing session, before its last frame.
    pub struct PairLink {
        pub connection: Connection,
        pub send: SendStream,
        pub recv: RecvStream,
    }

    /// Connects on `aichatrooms/pair/1` and sends `hello`.
    ///
    /// # Errors
    ///
    /// A text when the connection or the write fails, or `wait` ends.
    pub async fn open_pair(
        endpoint: &Endpoint,
        addr: EndpointAddr,
        hello: &PairFromPhone,
        wait: Duration,
    ) -> Result<PairLink, String> {
        open(endpoint, addr, hello, wait)
            .await
            .map_err(|(text, _)| text)
    }

    /// [`open_pair`], with the close of the connection when the computer
    /// closed it before the `Hello` was written.
    async fn open(
        endpoint: &Endpoint,
        addr: EndpointAddr,
        hello: &PairFromPhone,
        wait: Duration,
    ) -> Result<PairLink, (String, Option<ConnectionError>)> {
        let connection = tokio::time::timeout(wait, endpoint.connect(addr, PAIR_ALPN))
            .await
            .map_err(|_| ("no answer".to_owned(), None))?
            .map_err(|error| {
                let close = match &error {
                    ConnectError::Connection { source, .. }
                    | ConnectError::Connecting {
                        source: ConnectingError::ConnectionError { source, .. },
                        ..
                    } => Some(source.clone()),
                    _ => None,
                };
                (error.to_string(), close)
            })?;
        let (mut send, recv) = connection
            .open_bi()
            .await
            .map_err(|error| (error.to_string(), Some(error)))?;
        write_frame(&mut send, hello, PAIR_FRAME_MAX)
            .await
            .map_err(|error| (format!("{error:?}"), connection.close_reason()))?;
        Ok(PairLink {
            connection,
            send,
            recv,
        })
    }

    impl PairLink {
        /// The next frame of the computer, or `None` at the end or after
        /// `wait`.
        pub async fn next(&mut self, wait: Duration) -> Option<PairFromComputer> {
            tokio::time::timeout(
                wait,
                read_frame::<PairFromComputer, _>(&mut self.recv, PAIR_FRAME_MAX),
            )
            .await
            .ok()?
            .ok()
        }

        /// Each frame of the computer until the last one.
        pub async fn rest(&mut self, wait: Duration) -> Vec<PairFromComputer> {
            let mut frames = Vec::new();
            while let Some(frame) = self.next(wait).await {
                let last = !matches!(frame, PairFromComputer::Challenge { .. });
                frames.push(frame);
                if last {
                    break;
                }
            }
            frames
        }

        pub fn close(&self) {
            self.connection.close(VarInt::from_u32(0), b"");
        }
    }

    /// One whole pairing session: each frame of the computer.
    ///
    /// The computer closes a pairing connection that does not prove the
    /// pairing key of the window with the code 0 right after the handshake
    /// (`RemoteService::connected`). That close can reach the phone before
    /// the connect or the write of the `Hello` ends, mostly under load
    /// (issue #650). The computer then sent no frame, so the result is no
    /// frame, as when the close comes after the write. Each other error
    /// stays an error.
    ///
    /// # Errors
    ///
    /// See [`open_pair`].
    pub async fn pair(
        endpoint: &Endpoint,
        addr: EndpointAddr,
        hello: &PairFromPhone,
        wait: Duration,
    ) -> Result<Vec<PairFromComputer>, String> {
        let mut link = match open(endpoint, addr, hello, wait).await {
            Ok(link) => link,
            Err((_, Some(ConnectionError::ApplicationClosed(close))))
                if close.error_code == VarInt::from_u32(0) =>
            {
                return Ok(Vec::new());
            }
            Err((text, _)) => return Err(text),
        };
        let frames = link.rest(wait).await;
        link.close();
        Ok(frames)
    }

    /// What one pairing session gave the phone.
    #[derive(Debug)]
    pub struct PairOutcome {
        /// Each frame of the computer.
        pub frames: Vec<PairFromComputer>,
        /// With no frame: the application close code of the computer, when
        /// the computer closed the connection in `wait`. `None` with a
        /// frame, and when the connection ended in another way.
        pub close_code: Option<u64>,
    }

    /// [`pair`], with the close code of the computer when it sent no frame.
    /// Section 7.4: a pairing connection has no close code, so a refused
    /// pairing connection closes with the code 0 (issue 5.1).
    ///
    /// # Errors
    ///
    /// A text when the connection fails before the `Hello` in another way
    /// than an application close.
    pub async fn pair_outcome(
        endpoint: &Endpoint,
        addr: EndpointAddr,
        hello: &PairFromPhone,
        wait: Duration,
    ) -> Result<PairOutcome, String> {
        let mut link = match open(endpoint, addr, hello, wait).await {
            Ok(link) => link,
            Err((_, Some(ConnectionError::ApplicationClosed(close)))) => {
                return Ok(PairOutcome {
                    frames: Vec::new(),
                    close_code: Some(close.error_code.into_inner()),
                });
            }
            Err((text, _)) => return Err(text),
        };
        let frames = link.rest(wait).await;
        let close_code = if frames.is_empty() {
            match tokio::time::timeout(wait, link.connection.closed()).await {
                Ok(ConnectionError::ApplicationClosed(close)) => {
                    Some(close.error_code.into_inner())
                }
                _ => None,
            }
        } else {
            None
        };
        link.close();
        Ok(PairOutcome { frames, close_code })
    }

    /// A connection of a paired phone after its `Welcome`.
    pub struct PhoneLink {
        pub connection: Connection,
        pub send: SendStream,
        pub recv: RecvStream,
        pub welcome: FromComputer,
    }

    /// Connects on `aichatrooms/remote/1`, sends the `Hello` and reads the
    /// `Welcome`.
    ///
    /// # Errors
    ///
    /// A text when the connection fails, closes, or `wait` ends.
    pub async fn connect(
        endpoint: &Endpoint,
        addr: EndpointAddr,
        app_version: &str,
        wait: Duration,
    ) -> Result<PhoneLink, String> {
        let connection = tokio::time::timeout(wait, endpoint.connect(addr, REMOTE_ALPN))
            .await
            .map_err(|_| "no answer".to_owned())?
            .map_err(|error| error.to_string())?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|error| error.to_string())?;
        let hello = FromPhone::Hello {
            protocol: PROTOCOL,
            app_version: app_version.to_owned(),
        };
        write_frame(&mut send, &hello, CONTROL_FRAME_MAX)
            .await
            .map_err(|error| format!("{error:?}"))?;
        let welcome = tokio::time::timeout(
            wait,
            read_frame::<FromComputer, _>(&mut recv, CONTROL_FRAME_MAX),
        )
        .await
        .map_err(|_| "no Welcome".to_owned())?
        .map_err(|error| format!("no Welcome: {error:?}, {:?}", connection.close_reason()))?;
        Ok(PhoneLink {
            connection,
            send,
            recv,
            welcome,
        })
    }

    impl PhoneLink {
        /// Sends one control frame.
        ///
        /// # Errors
        ///
        /// A text when the write fails.
        pub async fn send(&mut self, frame: &FromPhone) -> Result<(), String> {
            write_frame(&mut self.send, frame, CONTROL_FRAME_MAX)
                .await
                .map_err(|error| format!("{error:?}"))
        }

        /// The close code of the computer, after at most `wait`.
        pub async fn closed_code(&self, wait: Duration) -> Option<u64> {
            let error = tokio::time::timeout(wait, self.connection.closed())
                .await
                .ok()?;
            match error {
                iroh::endpoint::ConnectionError::ApplicationClosed(close) => {
                    Some(close.error_code.into_inner())
                }
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use aichatrooms_remote::wire::PROTOCOL;

    use super::*;

    #[test]
    fn a_window_hides_its_secret_and_ends_with_no_text() {
        let computer = SecretKey::from_bytes(&[3; 32]).public();
        let mut window = Window::new(1, &computer, None, "Desk", 10).unwrap();
        let debug = format!("{window:?}");
        assert!(!debug.contains(&hex::encode(&window.secret)));
        let key = window.key.unwrap();
        assert!(!debug.contains(&hex::encode(key.as_bytes())));
        assert!(window.view().text.starts_with("aichatrooms-pair:1?"));
        assert_eq!(window.filter_key(), Some(key));
        window.end(PairingStep::Ended {
            reason: Reason::NoCode,
        });
        assert_eq!(window.filter_key(), None);
        assert!(!window.is_key(&key));
        assert!(window.view().text.is_empty());
        // The end zeroes the secret and forgets the public pairing key.
        assert_eq!(window.secret, [0; SECRET_BYTES]);
        assert!(window.key.is_none());
    }

    #[test]
    fn the_pairing_key_of_a_window_is_the_one_of_the_shared_derivation() {
        let computer = SecretKey::from_bytes(&[3; 32]).public();
        let window = Window::new(1, &computer, None, "Desk", 10).unwrap();
        let text = PairingText::parse(&window.view().text).unwrap();
        let seed = pairing_key_seed(&text.secret).unwrap();
        assert_eq!(
            Some(SecretKey::from_bytes(seed.bytes()).public()),
            window.key
        );
    }

    #[test]
    fn the_test_vector_of_section_8_1_gives_its_public_key() {
        let secret: [u8; 32] =
            hex::decode("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
                .unwrap();
        let seed = pairing_key_seed(&secret).unwrap();
        assert_eq!(
            hex::encode(SecretKey::from_bytes(seed.bytes()).public().as_bytes()),
            "5f8ca3678e97347c43e9182e2f80c02e7562f3d67718a27347d4da0f9a3c8776"
        );
    }

    #[test]
    fn a_version_that_does_not_fit_names_the_side_to_update() {
        use aichatrooms_remote::view::UpdateSide;
        assert_eq!(version_side(PROTOCOL, "0.2.1", "0.2.4"), None);
        assert_eq!(
            version_side(PROTOCOL, "0.1.9", "0.2.0"),
            Some(UpdateSide::Phone)
        );
        assert_eq!(
            version_side(PROTOCOL, "0.3.0", "0.2.0"),
            Some(UpdateSide::Computer)
        );
        assert_eq!(
            version_side(PROTOCOL + 1, "0.2.0", "0.2.0"),
            Some(UpdateSide::Computer)
        );
        assert_eq!(
            version_side(PROTOCOL, "x", "0.2.0"),
            Some(UpdateSide::Phone)
        );
    }
}
