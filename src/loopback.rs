// Hysteria terminates public QUIC and speaks HTTP/1 to this loopback listener.
use super::State;
use anyhow::{ensure, Result};
use axum::{body::Body, Router};
use bytes::{Buf, Bytes};
use http::{Request, Response, StatusCode};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;

type Quic = h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>;
pub enum Stream {
    H3(Quic),
    Local {
        input: Option<Bytes>,
        head: Option<oneshot::Sender<Response<Body>>>,
        output: Option<mpsc::Sender<std::io::Result<Bytes>>>,
    },
}
impl Stream {
    pub async fn recv_data(&mut self) -> Result<Option<Bytes>> {
        match self {
            Self::H3(q) => Ok(q
                .recv_data()
                .await?
                .map(|mut b| b.copy_to_bytes(b.remaining()))),
            Self::Local { input, .. } => Ok(input.take()),
        }
    }
    pub async fn send_response(&mut self, res: Response<()>) -> Result<()> {
        match self {
            Self::H3(q) => q.send_response(res).await?,
            Self::Local { head, output, .. } => {
                let (tx, rx) = mpsc::channel(2);
                *output = Some(tx);
                let head = head
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("duplicate headers"))?;
                ensure!(head
                    .send(res.map(|_| Body::from_stream(ReceiverStream::new(rx))))
                    .is_ok());
            }
        }
        Ok(())
    }
    pub async fn send_data(&mut self, data: Bytes) -> Result<()> {
        match self {
            Self::H3(q) => q.send_data(data).await?,
            Self::Local { output, .. } => {
                output
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("missing headers"))?
                    .send(Ok(data))
                    .await?
            }
        }
        Ok(())
    }
    pub async fn finish(&mut self) -> Result<()> {
        if let Self::H3(q) = self {
            q.finish().await?;
        }
        Ok(())
    }
}
async fn dispatch(state: Arc<State>, req: Request<Body>) -> Result<Response<Body>, StatusCode> {
    if req.headers().get("authorization").map(|h| h.as_bytes()) != Some(state.token.as_bytes()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let (parts, body) = req.into_parts();
    let data = tokio::time::timeout(Duration::from_secs(10), axum::body::to_bytes(body, 262144))
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let (tx, rx) = oneshot::channel();
    let stream = Stream::Local {
        input: (!data.is_empty()).then_some(data),
        head: Some(tx),
        output: None,
    };
    tokio::spawn(async move {
        let _ = super::handle(state, Request::from_parts(parts, ()), stream).await;
    });
    rx.await.map_err(|_| StatusCode::BAD_GATEWAY)
}
pub async fn serve(state: Arc<State>, addr: SocketAddr) -> Result<()> {
    ensure!(addr.ip().is_loopback(), "HTTP_BIND must use loopback");
    let app = Router::new().fallback(move |req: Request<Body>| dispatch(state.clone(), req));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    if addr.port() == 0 {
        println!("{}", listener.local_addr()?.port());
    }
    axum::serve(listener, app).await?;
    Ok(())
}
