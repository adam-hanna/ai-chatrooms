//! The case `relay-lies`: a relay that puts another endpoint ID on the packets of B.
//!
//! The relay server of `iroh-relay` is honest: it labels each packet with the key that the
//! client proved at the relay handshake. To show what a relay that lies can do, the spike
//! builds the same effect on 127.0.0.1 with no change of the relay server:
//!
//! - A relay client ("the liar") connects to the local relay with the secret key of P, a
//!   paired phone. The relay then labels each packet of the liar as a packet of P.
//! - Endpoint B has its own random key and no relay. It has a custom transport (the
//!   cargo feature `unstable-custom-transports`) that gives each QUIC datagram of B to the
//!   liar, and each datagram that the liar gets from A back to B.
//!
//! For A this is the same as a relay that lies: the packets come through the relay with
//! the endpoint ID of P, and the TLS handshake proves the key of B. The filter of A
//! accepts P (P is "in the list"), and `after_handshake` refuses B.

use std::{
    io,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};

use anyhow::{Context as _, Result};
use bytes::Bytes;
use iroh::{
    EndpointId, RelayUrl, SecretKey,
    dns::DnsResolver,
    endpoint::transports::{CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit},
    tls::CaTlsConfig,
};
use iroh_base::CustomAddr;
use iroh_relay::{
    client::ClientBuilder,
    protos::relay::{ClientToRelayMsg, Datagrams, RelayToClientMsg},
};
use n0_future::{SinkExt as _, StreamExt as _};
use tokio::sync::mpsc;

/// The custom transport ID of the spike (any number that iroh does not use).
pub const TRANSPORT_ID: u64 = 0x5300;

/// The custom address of A, as B sees it: the packets go to the liar.
pub fn addr_of_a() -> CustomAddr {
    CustomAddr::from_parts(TRANSPORT_ID, b"A")
}

fn addr_of_b() -> CustomAddr {
    CustomAddr::from_parts(TRANSPORT_ID, b"B")
}

/// The custom transport of B.
#[derive(Debug)]
pub struct Forward {
    to_liar: mpsc::Sender<Bytes>,
    from_liar: Mutex<Option<mpsc::Receiver<Bytes>>>,
}

#[derive(Debug)]
struct ForwardEndpoint {
    local: n0_watcher::Watchable<Vec<CustomAddr>>,
    to_liar: mpsc::Sender<Bytes>,
    from_liar: mpsc::Receiver<Bytes>,
}

#[derive(Debug)]
struct ForwardSender {
    to_liar: mpsc::Sender<Bytes>,
}

impl CustomTransport for Forward {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        let from_liar = self
            .from_liar
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .ok_or_else(|| io::Error::other("the transport binds only once"))?;
        Ok(Box::new(ForwardEndpoint {
            local: n0_watcher::Watchable::new(vec![addr_of_b()]),
            to_liar: self.to_liar.clone(),
            from_liar,
        }))
    }
}

impl CustomSender for ForwardSender {
    fn is_valid_send_addr(&self, addr: &CustomAddr) -> bool {
        addr.id() == TRANSPORT_ID
    }

    fn poll_send(
        &self,
        _cx: &mut Context,
        _dst: &CustomAddr,
        _src: Option<&CustomAddr>,
        transmit: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let size = transmit.segment_size.unwrap_or(transmit.contents.len());
        for datagram in transmit.contents.chunks(size.max(1)) {
            // A full queue drops the datagram, as a network does.
            let _ = self.to_liar.try_send(Bytes::copy_from_slice(datagram));
        }
        Poll::Ready(Ok(()))
    }
}

impl CustomEndpoint for ForwardEndpoint {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.local.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        Arc::new(ForwardSender {
            to_liar: self.to_liar.clone(),
        })
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [noq_udp::RecvMeta],
        recv_infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        let n = bufs.len().min(metas.len()).min(recv_infos.len());
        if n == 0 {
            return Poll::Ready(Ok(0));
        }
        let mut packets = Vec::new();
        match self.from_liar.poll_recv_many(cx, &mut packets, n) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(0) => return Poll::Ready(Err(io::Error::other("the liar stopped"))),
            Poll::Ready(_) => {}
        }
        let mut count = 0;
        for (i, data) in packets.into_iter().enumerate() {
            if bufs[i].len() < data.len() {
                continue;
            }
            bufs[i][..data.len()].copy_from_slice(&data);
            metas[i].len = data.len();
            metas[i].stride = data.len();
            recv_infos[i] = RecvInfo::new(addr_of_a(), Some(addr_of_b()));
            count += 1;
        }
        if count == 0 {
            // Each datagram was too large for its buffer: wait for the next one.
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(Ok(count))
    }
}

/// Starts the liar: a relay client with the key of P, which carries the datagrams of B
/// to A and back. Returns the transport for B. The tasks end when the endpoint of B and
/// the relay connection close.
pub async fn start(
    relay_url: &RelayUrl,
    ca: &CaTlsConfig,
    dns: DnsResolver,
    key_of_p: SecretKey,
    id_a: EndpointId,
) -> Result<(Forward, Vec<tokio::task::JoinHandle<()>>)> {
    let tls = ca
        .client_config(iroh::tls::default_provider())
        .context("tls config of the liar")?;
    let client = ClientBuilder::new(relay_url.clone(), key_of_p, dns)
        .tls_client_config(tls)
        .connect()
        .await
        .context("the liar did not connect to the local relay")?;
    let (mut stream, mut sink) = client.split();

    let (to_liar, mut liar_out) = mpsc::channel::<Bytes>(256);
    let (liar_in, from_liar) = mpsc::channel::<Bytes>(256);

    let up = tokio::spawn(async move {
        while let Some(data) = liar_out.recv().await {
            let msg = ClientToRelayMsg::Datagrams {
                dst_endpoint_id: id_a,
                datagrams: Datagrams::from(data),
            };
            if sink.send(msg).await.is_err() {
                break;
            }
        }
    });
    let down = tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            if let RelayToClientMsg::Datagrams {
                remote_endpoint_id,
                datagrams,
            } = msg
                && remote_endpoint_id == id_a
            {
                let size = datagrams
                    .segment_size
                    .map(|s| usize::from(s.get()))
                    .unwrap_or(datagrams.contents.len());
                for chunk in datagrams.contents.chunks(size.max(1)) {
                    if liar_in.send(Bytes::copy_from_slice(chunk)).await.is_err() {
                        return;
                    }
                }
            }
        }
    });

    Ok((
        Forward {
            to_liar,
            from_liar: Mutex::new(Some(from_liar)),
        },
        vec![up, down],
    ))
}
